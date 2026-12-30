//! `fastspice.tolerance`: the tolerance study (fs-cli `tol`) without files.

use std::path::{Path, PathBuf};

use fs_cli::job::Opts;
use fs_cli::study::StudyOptions;
use fs_cli::study_file::{StudyFile, exit};
use fs_cli::study_journal::Entry;
use fs_cli::tol::Config;
use fs_cli::tol::run::{self, Failure, Only, Options, Report};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyDict;

use super::{StudyHosts, Text, install_panic_hook, parse_mode, places, plain, watched, with_text};

fn open(
    study: &Bound<'_, PyDict>,
    mode: &str,
    lib_dirs: Vec<PathBuf>,
    text: &Text,
) -> PyResult<(StudyFile, StudyOptions)> {
    install_panic_hook();
    let f = StudyFile::from_table(plain::table(study)?, "", Path::new(""))
        .map_err(|p| PyValueError::new_err(p.to_string()))?;
    let opts = Opts {
        mode: parse_mode(mode)?,
        lib_dirs,
        ..Opts::default()
    };
    Ok((f, StudyOptions::new(with_text(opts, text))))
}

/// Every run of a study as a line of the journal, those of other parts after the deck's own.
pub fn lines(r: &Report) -> Vec<String> {
    let others = r.alternatives.iter().filter_map(|a| a.report.as_ref().ok());
    (r.runs.iter())
        .chain(others.flat_map(|r| &r.runs))
        .map(Entry::to_line)
        .collect()
}

fn lost() -> Failure {
    Failure::new(exit::INTERNAL, "the study ended without a result")
}

/// The study `study` (the tables of a study file as dicts): exit code, report as JSON, report as
/// text, every run as a line of the journal. A wrong study raises ValueError; any other problem
/// gives (code, "", message, []).
#[pyfunction]
#[pyo3(signature = (study, *, jobs=None, mode="run", lib_dirs=vec![], only=None, freeze=0, starts=None, hosts=None, text=None))]
#[allow(clippy::too_many_arguments)]
pub fn _tolerance(
    py: Python<'_>,
    study: &Bound<'_, PyDict>,
    jobs: Option<usize>,
    mode: &str,
    lib_dirs: Vec<PathBuf>,
    only: Option<&str>,
    freeze: usize,
    starts: Option<usize>,
    hosts: Option<StudyHosts>,
    text: Text,
) -> PyResult<(i32, String, String, Vec<String>)> {
    let (f, mut so) = open(study, mode, lib_dirs, &text)?;
    (so.jobs, so.hosts) = places(jobs, hosts, &so.opts)?;
    let mut o = Options {
        freeze,
        ..Options::default()
    };
    if let Some(s) = starts {
        o.starts = s.max(1);
    }
    if let Some(s) = only {
        let n = Only::NAMES.iter().find(|n| n.0 == s);
        o.only = Some(
            n.ok_or_else(|| {
                PyValueError::new_err(format!("only: {s:?}: need budget, worst or mc"))
            })?
            .1,
        );
        if freeze > 0 {
            return Err(PyValueError::new_err(
                "freeze needs the whole study, without only",
            ));
        }
    }
    let done = watched(py, |cancel| {
        run::run(&f, &[], so, None, &o, Some(cancel))
            .map(|r| (r.exit_code(), r.json(), r.text(), lines(&r)))
    })?;
    match done.unwrap_or_else(|| Err(lost())) {
        Ok(x) => Ok(x),
        Err(e) if e.code == exit::USAGE => Err(PyValueError::new_err(e.message)),
        Err(e) => Ok((e.code, String::new(), e.message, Vec::new())),
    }
}

/// Does the run `run` (a line of [`_tolerance`]) again and writes its `.raw` to `raw` and its
/// `.log` next to it: (0, "") or (exit code, message).
#[pyfunction]
#[pyo3(signature = (study, run, raw, *, mode="run", lib_dirs=vec![], text=None))]
pub fn _tolerance_run(
    py: Python<'_>,
    study: &Bound<'_, PyDict>,
    run: &str,
    raw: PathBuf,
    mode: &str,
    lib_dirs: Vec<PathBuf>,
    text: Text,
) -> PyResult<(i32, String)> {
    let (f, so) = open(study, mode, lib_dirs, &text)?;
    let old = Entry::from_line(run).ok_or_else(|| PyValueError::new_err("not a run"))?;
    let done = watched(py, |_| {
        let c = Config::read(&f)?;
        run::repeat(&f, &c, so, &old, &raw)
    })?;
    Ok(match done.unwrap_or_else(|| Err(lost())) {
        Ok(_) => (0, String::new()),
        Err(e) => (e.code, e.message),
    })
}

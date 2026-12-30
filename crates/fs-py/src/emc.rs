//! `fastspice.emc`: an EMC test plan (fs-cli `emc`) without a journal.

use std::path::{Path, PathBuf};

use fs_cli::emc::cmd;
use fs_cli::emc::plan::Plan;
use fs_cli::emc::report::Report;
use fs_cli::emc::run::{self, Options, Prepared};
use fs_cli::job::Opts;
use fs_cli::study::StudyOptions;
use fs_cli::study_file::exit;
use fs_cli::study_journal::Entry;
use fs_cli::tol::run::Failure;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyDict;

use super::{Text, install_panic_hook, parse_mode, plain, watched, with_text};

/// The plan of the dict, or of the file when there is one, and the options of its runs.
fn open(
    plan: &Bound<'_, PyDict>,
    file: Option<&Path>,
    mode: &str,
    lib_dirs: Vec<PathBuf>,
    text: &Text,
) -> PyResult<(Plan, StudyOptions)> {
    install_panic_hook();
    let wrong = |m: String| PyValueError::new_err(m);
    let plan = match file {
        Some(f) => {
            let text =
                std::fs::read_to_string(f).map_err(|e| wrong(format!("{}: {e}", f.display())))?;
            let name = f.file_name().unwrap_or_default().to_string_lossy();
            Plan::parse(&text, &name, f.parent().unwrap_or(Path::new("")))
                .map_err(|p| wrong(p.to_string()))?
        }
        None => {
            let mut p = Plan::from_table(plain::table(plan)?, "", Path::new(""))
                .map_err(|p| wrong(p.to_string()))?;
            p.name.clone_from(&p.deck);
            p
        }
    };
    let opts = Opts {
        mode: parse_mode(mode)?,
        lib_dirs,
        ..Opts::default()
    };
    Ok((plan, StudyOptions::new(with_text(opts, text))))
}

fn lost() -> Failure {
    Failure::new(exit::INTERNAL, "the plan ended without a result")
}

/// The plan `plan` (its tables as dicts) or `file`: exit code, report as JSON, report as text,
/// every run as a line of the journal. A wrong plan raises ValueError; any other problem gives
/// (code, "", message, []). `tune`: `--tune`, in the order that these runs of an earlier test give.
#[pyfunction]
#[pyo3(signature = (plan, *, file=None, jobs=None, mode="run", lib_dirs=vec![], only=vec![], at=None, html=None, tune=None, text=None))]
#[allow(clippy::too_many_arguments)]
pub fn _emc(
    py: Python<'_>,
    plan: &Bound<'_, PyDict>,
    file: Option<PathBuf>,
    jobs: Option<usize>,
    mode: &str,
    lib_dirs: Vec<PathBuf>,
    only: Vec<String>,
    at: Option<String>,
    html: Option<PathBuf>,
    tune: Option<Vec<String>>,
    text: Text,
) -> PyResult<(i32, String, String, Vec<String>)> {
    let (plan, mut so) = open(plan, file.as_deref(), mode, lib_dirs, &text)?;
    so.jobs = match jobs {
        Some(0) => return Err(PyValueError::new_err("jobs must be at least 1")),
        Some(j) => j,
        None => std::thread::available_parallelism().map_or(1, |n| n.get()),
    };
    let o = Options {
        only,
        port: at,
        ..Options::default()
    };
    let done = watched(py, |cancel| {
        if let Some(h) = &html {
            cmd::check_page(h, &plan.deck_path(), file.as_deref(), &so)?;
        }
        let p = Prepared::new(plan, &so, &o)?;
        let done = match &tune {
            Some(last) => {
                let last: Vec<Entry> = last.iter().filter_map(|l| Entry::from_line(l)).collect();
                run::tuned(&p, &so, &last, Some(cancel))?
            }
            None => run::run(&p, &so, None, Some(cancel))?,
        };
        let r = Report::new(&p, &done);
        if let Some(h) = &html {
            cmd::write_page(h, &p, &so, &done, &r)?;
        }
        let lines = done.results.runs.iter().map(|r| r.1.to_line()).collect();
        Ok((r.exit_code(), r.json(), r.text(), lines))
    })?;
    match done.unwrap_or_else(|| Err(lost())) {
        Ok(x) => Ok(x),
        Err(e) if e.code == exit::USAGE => Err(PyValueError::new_err(e.message)),
        Err(e) => Ok((e.code, String::new(), e.message, Vec::new())),
    }
}

/// Run number `run` of the runs `lines` of [`_emc`]: again with its waveforms in the `.raw`
/// `out` and the `.log` next to it, or (`deck`) as a deck with the test network in it. (0, "")
/// or (exit code, message).
#[pyfunction]
#[pyo3(signature = (plan, run, lines, out, *, deck=false, file=None, mode="run", lib_dirs=vec![], only=vec![], at=None, text=None))]
#[allow(clippy::too_many_arguments)]
pub fn _emc_run(
    py: Python<'_>,
    plan: &Bound<'_, PyDict>,
    run: u64,
    lines: Vec<String>,
    out: PathBuf,
    deck: bool,
    file: Option<PathBuf>,
    mode: &str,
    lib_dirs: Vec<PathBuf>,
    only: Vec<String>,
    at: Option<String>,
    text: Text,
) -> PyResult<(i32, String)> {
    let (plan, so) = open(plan, file.as_deref(), mode, lib_dirs, &text)?;
    let old: Option<Vec<Entry>> = lines.iter().map(|l| Entry::from_line(l)).collect();
    let old = old.ok_or_else(|| PyValueError::new_err("not the runs of a plan"))?;
    let o = Options {
        only,
        port: at,
        ..Options::default()
    };
    let done = watched(py, |_| {
        let p = Prepared::new(plan, &so, &o)?;
        let r = run::find(&p, run, &old)?;
        if deck {
            return cmd::write_deck(&p, &so, run, &r, &out);
        }
        let old = old.iter().find(|e| e.run == run);
        run::repeat(&p, &so, (run, &r), &out, old).map(|_| ())
    })?;
    Ok(match done.unwrap_or_else(|| Err(lost())) {
        Ok(()) => (0, String::new()),
        Err(e) => (e.code, e.message),
    })
}

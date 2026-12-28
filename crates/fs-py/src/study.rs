//! `fastspice.Study`: many runs of one deck with changed values (fs-cli `study`).

use std::ops::ControlFlow;
use std::path::PathBuf;

use fs_cli::job::{JobError, Opts};
use fs_cli::study::{self, Goal, Part, RunResult, RunSpec, StudyError, StudyOptions};
use fs_front::vary::{Nominal, Op, Override};
use fs_out::meas::eval::Num;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyComplex, PyDict, PyList};

use super::{error_dict, install_panic_hook, parse_mode, parse_spec, watched};

/// (name, part, min, max)
type GoalArg = (String, String, Option<f64>, Option<f64>);
/// (run number, `.step` point, overrides)
type RunArg = (u64, Option<usize>, Vec<(String, String, Number)>);
/// (name, value, why it cannot be changed)
type DeckValue = (String, Option<f64>, Option<String>);

/// A number, or a text as in a deck (`4.7k`).
#[derive(FromPyObject)]
pub enum Number {
    Num(f64),
    Text(String),
}

impl Number {
    fn value(&self) -> PyResult<f64> {
        match self {
            Number::Num(v) => Ok(*v),
            Number::Text(t) => fs_front::num::signed_value(t)
                .ok_or_else(|| PyValueError::new_err(format!("{t:?} is not a number"))),
        }
    }
}

fn raise(py: Python<'_>, e: &StudyError, deck: &std::path::Path) -> PyErr {
    match e {
        StudyError::Input(_) => PyValueError::new_err(e.message()),
        StudyError::Job(j) => {
            let make = || -> PyResult<PyErr> {
                let m = py.import("fastspice._study")?;
                let x = m.getattr("_error")?.call1((error_dict(py, j, deck)?,))?;
                Ok(PyErr::from_value(x))
            };
            make().unwrap_or_else(|e| e)
        }
    }
}

#[pyclass(frozen, module = "fastspice._native")]
pub struct Study {
    inner: study::Study,
    deck: PathBuf,
}

#[pymethods]
impl Study {
    #[new]
    #[pyo3(signature = (deck, *, jobs=None, mode="run", spec=None, lib_dirs=vec![],
        max_steps=None, goals=vec![]))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        py: Python<'_>,
        deck: PathBuf,
        jobs: Option<usize>,
        mode: &str,
        spec: Option<&str>,
        lib_dirs: Vec<PathBuf>,
        max_steps: Option<u64>,
        goals: Vec<GoalArg>,
    ) -> PyResult<Study> {
        install_panic_hook();
        let mut o = StudyOptions::new(Opts {
            mode: parse_mode(mode)?,
            spec: parse_spec(spec)?,
            lib_dirs,
            ..Opts::default()
        });
        o.jobs = match jobs {
            Some(0) => return Err(PyValueError::new_err("jobs must be at least 1")),
            Some(j) => j,
            None => std::thread::available_parallelism().map_or(1, |n| n.get()),
        };
        o.max_steps = max_steps;
        for (name, part, min, max) in goals {
            let part = match part.as_str() {
                "db" => Part::Db,
                "mag" => Part::Mag,
                "phase" => Part::Phase,
                "re" => Part::Re,
                "im" => Part::Im,
                p => {
                    return Err(PyValueError::new_err(format!(
                        "goal {name}: part must be db, mag, phase, re or im, got {p:?}"
                    )));
                }
            };
            o.goals.push(Goal {
                name,
                part,
                min,
                max,
            });
        }
        let inner = py
            .detach(|| study::Study::open(&deck, o, None))
            .map_err(|e| raise(py, &e, &deck))?;
        Ok(Study { inner, deck })
    }

    fn run_batch<'py>(&self, py: Python<'py>, runs: Vec<RunArg>) -> PyResult<Bound<'py, PyList>> {
        let mut specs = Vec::with_capacity(runs.len());
        for (index, point, ovs) in runs {
            let mut overrides = Vec::with_capacity(ovs.len());
            for (target, op, v) in ovs {
                let v = v
                    .value()
                    .map_err(|e| PyValueError::new_err(format!("{target}: {}", e.value(py))))?;
                let op = match op.as_str() {
                    "=" => Op::Set(v),
                    "*" => Op::Scale(v),
                    "+" => Op::Add(v),
                    o => return Err(PyValueError::new_err(format!("{target}: operation {o:?}"))),
                };
                overrides.push(Override { target, op });
            }
            specs.push(RunSpec {
                index,
                overrides,
                point,
            });
        }
        let r = watched(py, |cancel| {
            let mut out: Vec<RunResult> = Vec::with_capacity(specs.len());
            let r = self.inner.run_batch(&specs, Some(cancel), |r| {
                out.push(r);
                ControlFlow::Continue(())
            });
            r.map(|()| out)
        })?
        .unwrap_or_else(|| {
            let m = "the batch ended without a result".to_string();
            Err(StudyError::Job(JobError::Internal(m)))
        });
        let out = PyList::empty(py);
        for r in r.map_err(|e| raise(py, &e, &self.deck))? {
            out.append(result(py, r)?)?;
        }
        Ok(out)
    }

    fn values(&self, patterns: Vec<String>) -> PyResult<Vec<DeckValue>> {
        let p: Vec<&str> = patterns.iter().map(String::as_str).collect();
        let a =
            (self.inner.catalog().assign(&p)).map_err(|e| PyValueError::new_err(e.to_string()))?;
        Ok(a.into_iter()
            .map(|a| {
                let name = a.slot.to_string();
                match a.nominal {
                    Nominal::Num(v) => (name, Some(v), None),
                    Nominal::Unset => (name, None, None),
                    Nominal::Fixed(m) => (name, None, Some(m)),
                }
            })
            .collect())
    }
}

fn result(py: Python<'_>, r: RunResult) -> PyResult<Bound<'_, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("index", r.index)?;
    d.set_item("status", r.status.name())?;
    d.set_item("reason", r.reason)?;
    let applied = PyDict::new(py);
    for a in &r.applied {
        applied.set_item(a.slot.to_string(), a.value)?;
    }
    d.set_item("applied", applied)?;
    let points = PyList::empty(py);
    for p in r.points {
        let (step, values, missing) = (PyDict::new(py), PyDict::new(py), PyDict::new(py));
        for (n, v) in p.step {
            step.set_item(n, v)?;
        }
        for (n, v) in p.values {
            match v {
                Ok(Num::R(x)) => values.set_item(n, x)?,
                Ok(Num::C(z)) => values.set_item(n, PyComplex::from_doubles(py, z.re, z.im))?,
                Err(m) => missing.set_item(n, m)?,
            }
        }
        let x = PyDict::new(py);
        x.set_item("step", step)?;
        x.set_item("values", values)?;
        x.set_item("missing", missing)?;
        points.append(x)?;
    }
    d.set_item("points", points)?;
    d.set_item("steps", r.steps)?;
    d.set_item("notices", r.notices)?;
    Ok(d)
}

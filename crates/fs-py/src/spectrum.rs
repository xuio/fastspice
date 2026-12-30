//! `.hb` results (python/fastspice/_hb.py): the functions of `.meas hb` on the lines of a finished
//! run, by the same code (fs-out `meas`), and the waveform of a spectrum.

use fs_out::meas::eval::{FailReason, MeasEnv, Num, Plots, PowerTerms, Stop, evaluate};
use fs_out::meas::hb::{HbStep, across};
use fs_out::meas::parse::{MeasSpec, parse_meas};
use fs_out::{AnalysisKind, C64, Column, Plot};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyBytes;

use crate::complex_values;

/// One `.step` point.
struct Point {
    plot: Plot,
    values: Vec<(String, f64)>,
    /// The run has a WARNING about this solution.
    doubt: bool,
}

/// The lines of every `.step` point of a `.hb` run.
#[pyclass(frozen, name = "_Lines", module = "fastspice._native")]
pub(crate) struct Lines {
    points: Vec<Point>,
    env: MeasEnv,
}

fn doubles(b: &[u8]) -> PyResult<Vec<f64>> {
    if b.len() % 8 != 0 {
        return Err(PyValueError::new_err("float64 values expected"));
    }
    Ok((b.chunks_exact(8))
        .map(|c| f64::from_ne_bytes(c.try_into().expect("8 bytes")))
        .collect())
}

/// Swept values, "has a WARNING", frequencies (`float64`), columns (`complex128`).
type Given<'a> = (
    Vec<(String, f64)>,
    bool,
    Vec<u8>,
    Vec<(String, Bound<'a, PyBytes>)>,
);

/// Per card and point its value or why there is none, then the WARNING and NOTICE lines.
type Found = (Vec<Vec<Result<f64, String>>>, Vec<String>);

impl Lines {
    fn run(&self, cards: &[String]) -> Result<Found, String> {
        let specs: Vec<MeasSpec> = (cards.iter().enumerate())
            .map(|(k, c)| parse_meas(&format!(".meas hb m{k} {c}"), AnalysisKind::Hb))
            .collect::<Result<_, _>>()?;
        let mut results: Vec<_> = (self.points.iter())
            .map(|p| {
                let mut plots = Plots::default();
                plots.set(&p.plot);
                evaluate(&specs, plots, &self.env)
            })
            .collect();
        let mut notices = vec![Vec::new(); results.len()];
        let mut log = notices.clone();
        let mut steps: Vec<HbStep<'_>> = (self.points.iter().zip(&mut results))
            .zip(notices.iter_mut().zip(&mut log))
            .map(|((p, results), (notices, log))| HbStep {
                values: &p.values,
                doubt: p.doubt,
                results,
                notices,
                log,
            })
            .collect();
        across(&specs, &mut steps);
        let value = |v: &Result<Num, Stop>| match v {
            Ok(v) => Ok(v.re()),
            Err(Stop::Error(m)) => Err(m.clone()),
            Err(Stop::Fail(FailReason::NoVector(n))) => Err(format!(
                "{n} is not among the vectors of this run: run with vectors=\"all\", and name it on \
                 .save if the deck has that card"
            )),
            Err(Stop::Fail(w)) => Err(format!("no value: {w:?}")),
        };
        let out = (0..specs.len())
            .map(|i| results.iter().map(|r| value(&r[i].value)).collect())
            .collect();
        Ok((out, notices.concat()))
    }
}

/// A value, or `None` and the reason.
type Answer = (Option<f64>, Option<String>);

#[pymethods]
impl Lines {
    #[new]
    fn new(points: Vec<Given<'_>>, powers: Vec<(String, PowerTerms)>) -> PyResult<Self> {
        let points = (points.into_iter())
            .map(|(values, doubt, f, cols)| {
                let mut names = vec!["frequency".to_string()];
                let mut data = vec![Column::Real(doubles(&f)?)];
                for (n, b) in cols {
                    let v = complex_values(b.as_bytes())?;
                    let v = v.iter().map(|z| C64 { re: z.re, im: z.im }).collect();
                    names.push(n);
                    data.push(Column::Complex(v));
                }
                let plot = Plot::new(AnalysisKind::Hb, Some(0), names, data)
                    .map_err(PyValueError::new_err)?;
                Ok(Point {
                    plot,
                    values,
                    doubt,
                })
            })
            .collect::<PyResult<_>>()?;
        let env = MeasEnv {
            powers,
            ..MeasEnv::default()
        };
        Ok(Lines { points, env })
    }

    /// `cards`: what stands behind the name of a `.meas hb` card, `THD V(out) AT=1Meg`.
    fn meas(
        &self,
        py: Python<'_>,
        cards: Vec<String>,
    ) -> PyResult<(Vec<Vec<Answer>>, Vec<String>)> {
        let (out, notes) = py
            .detach(|| self.run(&cards))
            .map_err(PyValueError::new_err)?;
        let one = |r: Result<f64, String>| match r {
            Ok(v) => (Some(v), None),
            Err(m) => (None, Some(m)),
        };
        let out = (out.into_iter())
            .map(|c| c.into_iter().map(one).collect())
            .collect();
        Ok((out, notes))
    }
}

/// `x(t) = X(0) + sum Re(X(f) exp(j 2 pi f t))` at the times `t` (`float64` bytes in and out): the
/// sum of `fs_out::hb::wave`, at any times.
#[pyfunction]
pub(crate) fn _hb_wave<'py>(
    py: Python<'py>,
    f: &[u8],
    x: &[u8],
    t: &[u8],
) -> PyResult<Bound<'py, PyBytes>> {
    let (f, x, t) = (doubles(f)?, complex_values(x)?, doubles(t)?);
    if f.len() != x.len() {
        return Err(PyValueError::new_err("one phasor per line is needed"));
    }
    let v: Vec<u8> = py.detach(|| {
        (t.iter())
            .flat_map(|t| {
                let sum = f.iter().zip(&x).fold(0.0, |s, (f, x)| {
                    if x.re == 0.0 && x.im == 0.0 {
                        return s;
                    }
                    let turns = f * t;
                    let w = std::f64::consts::TAU * (turns - turns.floor());
                    s + (x.re * fs_libm::cos(w) - x.im * fs_libm::sin(w))
                });
                sum.to_ne_bytes()
            })
            .collect()
    });
    Ok(PyBytes::new(py, &v))
}

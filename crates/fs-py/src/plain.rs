//! Python data as the plain data of a study file (fs-cli `study_file`): a dict is a table, so
//! `fastspice.optimize(...)` and a `.toml` file go through the same checks.

use fs_cli::study_file::{Data, Entry, Node, Table};
use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyString};

fn node(v: &Bound<'_, PyAny>, name: &str) -> PyResult<Node> {
    // bool is an int in Python: first
    let data = if v.is_instance_of::<PyBool>() {
        Data::Bool(v.extract()?)
    } else if v.is_instance_of::<PyString>() {
        Data::Text(v.extract()?)
    } else if let Ok(d) = v.cast::<PyDict>() {
        Data::Table(table(d)?)
    } else if let Ok(i) = v.extract::<i64>() {
        Data::Int(i)
    } else if let Ok(x) = v.extract::<f64>() {
        Data::Num(x)
    } else if let Ok(l) = v.try_iter() {
        // list, tuple, range, array
        Data::List(l.map(|x| node(&x?, name)).collect::<PyResult<_>>()?)
    } else {
        return Err(PyTypeError::new_err(format!(
            "{name}: need a number, a text, true/false, a list or a dict, got {}",
            v.get_type().name()?
        )));
    };
    Ok(Node { line: 0, data })
}

/// A dict with text keys; entries that are `None` are left out.
pub fn table(d: &Bound<'_, PyDict>) -> PyResult<Table> {
    let mut t = Table::default();
    for (k, v) in d.iter() {
        let key: String = k
            .extract()
            .map_err(|_| PyTypeError::new_err(format!("names must be texts, got {k}")))?;
        if !v.is_none() {
            let value = node(&v, &key)?;
            t.0.push(Entry {
                key,
                line: 0,
                value,
            });
        }
    }
    Ok(t)
}

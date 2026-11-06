//! The common input of every analysis: the runs of a raw (one per `.step` run) with their time
//! axis and the selected signals, built by the caller (fs-cli `analyze` from a `.raw`).

/// One selected vector of a run (real; a transient's complex column is taken as its real part
/// by the caller).
#[derive(Debug, Clone, PartialEq)]
pub struct Signal {
    /// The trace name as the raw spells it, e.g. `V(out)`.
    pub name: String,
    /// SI unit from the raw variable type: `V`, `A` or empty.
    pub unit: String,
    pub y: Vec<f64>,
}

/// One run (`.step` point) of a raw.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    /// 1-based run index in the raw.
    pub step: usize,
    /// The `.step` label from the run's `.log` (`filt=0`), when known.
    pub label: Option<String>,
    /// The scale vector (time of a transient).
    pub x: Vec<f64>,
    pub signals: Vec<Signal>,
}

impl Run {
    /// The signal named `name` (case-insensitive, as the CLI matches traces).
    pub fn signal(&self, name: &str) -> Option<&Signal> {
        self.signals
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(name))
    }
}

/// The runs an analysis reads, plus where they came from (for the report).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RunSet {
    /// The raw (or deck) path as given; echoed in the JSON.
    pub source: String,
    pub runs: Vec<Run>,
}

/// Checks the scale vector of a run: finite and non-decreasing, at least 2 points (a raw may
/// repeat a time point at a breakpoint; a decreasing time is a corrupt or non-transient plot).
pub fn check_axis(x: &[f64]) -> Result<(), String> {
    if x.len() < 2 {
        return Err(format!(
            "{} point(s): need a transient with at least 2",
            x.len()
        ));
    }
    if let Some(i) = x.iter().position(|v| !v.is_finite()) {
        return Err(format!("time point {i} is not finite"));
    }
    if let Some(i) = x.windows(2).position(|w| w[1] < w[0]) {
        return Err(format!(
            "time decreases at point {} ({:e} -> {:e})",
            i + 1,
            x[i],
            x[i + 1]
        ));
    }
    Ok(())
}

/// The first index of `y` that is not finite (NaN / inf), if any.
pub fn first_non_finite(y: &[f64]) -> Option<usize> {
    y.iter().position(|v| !v.is_finite())
}

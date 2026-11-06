//! Shared run selection for the raw post-processing commands (`fastspice emi`, `fastspice analyze`).

use std::path::Path;

/// `.step` labels from the run's `.log` next to the raw (`.step x=1` lines), when their count
/// matches the runs.
pub fn step_labels(raw: &Path, runs: usize) -> Option<Vec<String>> {
    let b = std::fs::read(raw.with_extension("log")).ok()?;
    let text = fs_out::log::decode_log(&b);
    let l: Vec<String> = text
        .lines()
        .filter_map(|l| l.trim_start_matches('\u{feff}').strip_prefix(".step "))
        .map(|s| s.trim().to_string())
        .collect();
    (l.len() == runs).then_some(l)
}

/// The 0-based run indices for a 1-based `--steps` list (all runs when `None`); `Err` names the
/// first entry beyond the `runs` in the raw.
pub fn select_steps(steps: Option<&[usize]>, runs: usize) -> Result<Vec<usize>, String> {
    match steps {
        Some(s) => {
            if let Some(&bad) = s.iter().find(|&&i| i > runs) {
                return Err(format!("--steps {bad}: the raw has {runs} run(s)"));
            }
            Ok(s.iter().map(|i| i - 1).collect())
        }
        None => Ok((0..runs).collect()),
    }
}

/// The `.step` labels when the raw holds more than one run.
pub fn labels_if_stepped(raw: &Path, runs: usize) -> Option<Vec<String>> {
    if runs > 1 {
        step_labels(raw, runs)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_steps() {
        assert_eq!(select_steps(None, 3).unwrap(), vec![0, 1, 2]);
        assert_eq!(select_steps(Some(&[3, 1]), 3).unwrap(), vec![2, 0]);
        assert_eq!(
            select_steps(Some(&[4]), 3).unwrap_err(),
            "--steps 4: the raw has 3 run(s)"
        );
    }
}

//! Shared run selection for the raw post-processing commands (`fastspice emi`, `fastspice analyze`).

use std::path::{Path, PathBuf};

/// The `.log` of the run that wrote `raw`: next to it with its stem (`x.fra_1.raw`, an FRA raw:
/// `x.log`).
fn log_of(raw: &Path) -> PathBuf {
    let log = raw.with_extension("log");
    let name = raw.file_name().map(|n| n.to_string_lossy().into_owned());
    // the last `.fra_<n>.raw` (the stem may hold dots)
    let stem = name.as_deref().and_then(|n| {
        let i = n.rfind(".fra_")?;
        crate::bundle::fra_dev(&n[i + 1..]).map(|_| &n[..i])
    });
    match stem {
        Some(s) if !log.exists() => raw.with_file_name(format!("{s}.log")),
        _ => log,
    }
}

/// The number of `.step` points the run's `.log` next to the raw lists (`None`: no log, or not
/// stepped).
pub fn logged_steps(raw: &Path) -> Option<usize> {
    Some(all_labels(raw)?.len()).filter(|&n| n > 0)
}

/// `.step` labels from the run's `.log` next to the raw (`.step x=1` lines), when their count
/// matches the runs.
pub fn step_labels(raw: &Path, runs: usize) -> Option<Vec<String>> {
    all_labels(raw).filter(|l| l.len() == runs)
}

fn all_labels(raw: &Path) -> Option<Vec<String>> {
    let b = std::fs::read(log_of(raw)).ok()?;
    let text = fs_out::log::decode_log(&b);
    let l: Vec<String> = text
        .lines()
        .filter_map(|l| l.trim_start_matches('\u{feff}').strip_prefix(".step "))
        .map(|s| s.trim().to_string())
        .collect();
    Some(l)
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

    /// An FRA raw's labels come from the run's log, whose stem lacks `.fra_<n>`.
    #[test]
    fn fra_raw_reads_the_runs_log() {
        for (raw, log) in [
            ("d/x.raw", "d/x.log"),
            ("d/x.fra_1.raw", "d/x.log"),
            ("d/x.y.fra_a.fra_12.raw", "d/x.y.fra_a.log"),
            ("d/x.fra_.raw", "d/x.fra_.log"),
        ] {
            assert_eq!(log_of(Path::new(raw)), Path::new(log), "{raw}");
        }
    }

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

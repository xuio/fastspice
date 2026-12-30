//! The device columns of a stepped `.noise` run. A step has a column for each element that
//! makes noise there: a coil with `Rser={r}` has none at `r = 0`. The raw has one header, that of
//! the first step, so every step writes the columns of all of them, 0 where an element is silent.

use fs_ir::output::{RowFlags, RowMeta, RowSink};
use fs_ir::{Analysis, Circuit};
use std::sync::Arc;

use crate::job::{JobError, Opts};

/// The device columns of all steps (an order that no step tells is any), `None`: each step has the same (or
/// it is no stepped `.noise` run).
pub(crate) fn of_steps(
    first: &Circuit,
    n: usize,
    mut circuit: impl FnMut(usize) -> Result<Arc<Circuit>, JobError>,
    o: &Opts,
) -> Option<Vec<String>> {
    if n < 2 || !matches!(first.analyses.first(), Some(Analysis::Noise { .. })) {
        return None;
    }
    let mut all: Vec<String> = Vec::new();
    let mut same = true;
    for i in 0..n {
        // (a step that cannot be planned says so itself when it runs)
        let names = circuit(i)
            .ok()
            .and_then(|c| crate::engine::noise_names(&c, o.spec).ok());
        let Some(names) = names else { continue };
        if i > 0 && names == all {
            continue;
        }
        same &= i == 0;
        join(&mut all, &names);
    }
    (!same).then_some(all)
}

/// Those of `names` that are not in `all` yet, each behind the one before it.
fn join(all: &mut Vec<String>, names: &[String]) {
    let mut at = 0;
    for n in names {
        match all.iter().position(|a| a == n) {
            Some(k) => at = at.max(k + 1),
            None => {
                all.insert(at, n.clone());
                at += 1;
            }
        }
    }
}

/// Rows with the device columns `all`, between `gain` and `V(onoise)`.
pub(crate) struct Filled<'a> {
    inner: &'a mut dyn RowSink,
    all: &'a [String],
    /// Per column that is written the one of the step.
    from: Vec<Option<usize>>,
    row: Vec<f64>,
}

impl<'a> Filled<'a> {
    pub fn new(inner: &'a mut dyn RowSink, all: &'a [String]) -> Filled<'a> {
        Filled {
            inner,
            all,
            from: Vec::new(),
            row: Vec::new(),
        }
    }
}

impl RowSink for Filled<'_> {
    fn begin(&mut self, analysis: &str, columns: &[String]) {
        let end = (columns.iter().position(|c| c == "V(onoise)")).unwrap_or(columns.len());
        let own = |n: &String| columns[..end].iter().position(|c| c == n);
        // `gain`, the devices, the rest
        self.from = (0..end.min(1))
            .map(Some)
            .chain(self.all.iter().map(own))
            .chain((end..columns.len()).map(Some))
            .collect();
        let names: Vec<String> = (columns[..end.min(1)].iter())
            .chain(self.all)
            .chain(&columns[end..])
            .cloned()
            .collect();
        self.inner.begin(analysis, &names);
    }
    fn meta(&mut self, meta: &RowMeta) {
        let mut meta = meta.clone();
        if !meta.plain_columns.is_empty() {
            let own = |k: &Option<usize>| k.is_some_and(|k| meta.plain_columns[k]);
            meta.plain_columns = self.from.iter().map(own).collect();
        }
        self.inner.meta(&meta);
    }
    fn row(&mut self, scale: f64, values: &[f64]) {
        self.row_flags(scale, values, RowFlags::default());
    }
    fn row_flags(&mut self, scale: f64, values: &[f64], flags: RowFlags) {
        self.row.clear();
        (self.row).extend(self.from.iter().map(|k| k.map_or(0.0, |k| values[k])));
        self.inner.row_flags(scale, &self.row, flags);
    }
    fn restart(&mut self) {
        self.inner.restart();
    }
    fn end(&mut self) {
        self.inner.end();
    }
}

#[cfg(test)]
mod tests {
    use super::{Filled, join};
    use fs_ir::output::{RowSink, Waveforms};

    fn names(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn columns_of_all_steps() {
        let steps = ["c r2", "l1 r1 r2", "c l2 r2", "", "r2 v", "c l2 r2 v"].map(names);
        let mut all = Vec::new();
        for step in &steps {
            join(&mut all, step);
        }
        // each name once, and the order of every step as it is there
        let mut once = all.clone();
        once.sort();
        assert_eq!(once, names("c l1 l2 r1 r2 v"));
        for step in &steps {
            let own: Vec<&String> = all.iter().filter(|a| step.contains(a)).collect();
            assert_eq!(own, step.iter().collect::<Vec<_>>(), "{all:?}");
        }
    }

    #[test]
    fn silent_elements_are_zero() {
        let all = names("V(l1) V(r1)");
        let mut w = Waveforms::default();
        let mut f = Filled::new(&mut w, &all);
        f.begin("noise", &names("gain V(r1) V(onoise) V(inoise)"));
        f.row(1.0, &[2.0, 3.0, 4.0, 5.0]);
        f.end();
        assert_eq!(w.columns, names("gain V(l1) V(r1) V(onoise) V(inoise)"));
        let row: Vec<f64> = w.data.iter().map(|c| c[0]).collect();
        assert_eq!(row, [2.0, 0.0, 3.0, 4.0, 5.0]);
    }
}

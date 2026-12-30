//! `--tune` of the test plans: a step of tuning a board.
//!
//! One list of all cases the verdict rests on, sorted once by the margin they had in the last test and
//! worked through from the top. It ends at the first FAIL; without one every case runs, so a PASS is that of
//! the whole test. Where the order comes from has no influence on a result, only on how soon a FAIL is seen.

use crate::study_journal::Entry;

/// What the report says about a test in this order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tune {
    /// The run that fails and ended the test: the first one of the list, whatever ran beside it.
    pub fail: Option<u64>,
    /// So many runs of the plan count ...
    pub done: usize,
    /// ... of so many that the verdict rests on.
    pub of: usize,
    /// What does not decide and did not run.
    pub left_out: String,
    /// Whether an earlier test gave the order.
    pub sorted: bool,
}

impl Tune {
    /// For the first line of the report.
    pub fn headline(&self) -> String {
        match self.fail {
            Some(k) => format!(
                "ended at the first FAIL, run {k}, after {} of {} runs",
                self.done, self.of
            ),
            None => format!("all {} runs that decide are done", self.of),
        }
    }

    pub fn notes(&self) -> Vec<String> {
        let order = match self.sorted {
            true => "the runs were in the order of their margins in the last test",
            false => "the runs were in the order of the plan: there are no margins to sort by",
        };
        let mut v = vec![order.to_string()];
        if !self.left_out.is_empty() {
            v.push(format!("not run, as it does not decide: {}", self.left_out));
        }
        if let Some(k) = self.fail {
            v.push(format!(
                "the waveforms of the FAIL: the same command with --tune --run {k}"
            ));
        }
        v
    }

    pub fn json(&self) -> String {
        fs_analysis::json::Obj::new()
            .raw("fail", self.fail.map_or("null".into(), |k| k.to_string()))
            .int("done", self.done)
            .int("of", self.of)
            .str("left_out", &self.left_out)
            .bool("sorted", self.sorted)
            .finish()
    }
}

/// `(run, whether it can FAIL, its part of the limit in the last test: 1 is the limit)` in the order of the
/// plan -> the list: the least margin first, then those that nothing is known of, then those that cannot FAIL.
pub fn sort(mut runs: Vec<(usize, bool, Option<f64>)>) -> Vec<usize> {
    let part = |r: &(usize, bool, Option<f64>)| r.2.filter(|_| r.1).unwrap_or(-1.0);
    runs.sort_by(|a, b| b.1.cmp(&a.1).then(part(b).total_cmp(&part(a))));
    runs.into_iter().map(|r| r.0).collect()
}

/// Run `k` of a test of the kind `kind` among the runs of an earlier test, whatever the deck was then.
pub fn find<'a>(last: &'a [Entry], k: usize, kind: &str) -> Option<&'a Entry> {
    last.iter().find(|e| e.run == k as u64 && e.kind == kind)
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn one_list_by_margin() {
        let runs = vec![
            (4, true, None),
            (5, true, Some(0.2)),
            (6, false, Some(9.0)),
            (7, true, Some(1.5)),
            (8, true, Some(0.2)),
            (9, true, Some(0.0)),
            (10, true, Some(f64::INFINITY)),
        ];
        assert_eq!(sort(runs), [10, 7, 5, 8, 9, 4, 6]);
    }
}

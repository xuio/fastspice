//! The WARNING lines of the runs of a study, for its report. A run with a WARNING counts
//! like any other, so its report has to say that some of its numbers are less certain. The lines
//! themselves are in the journal.

use std::collections::BTreeMap;

/// Kinds that are listed.
const MOST: usize = 8;

#[derive(Debug)]
struct Kind {
    key: String,
    /// The first line of the kind, and its run.
    text: String,
    first: u64,
    runs: usize,
}

/// `.meas hb` says it of each result of a run whose solution has a WARNING; the report has that one.
const FOLLOWS: &str = "the run itself has a WARNING about its solution";

/// Collects them, run by run.
#[derive(Debug, Default)]
pub struct Warnings {
    runs: usize,
    kinds: Vec<Kind>,
    /// The lines of each group of runs (the designs of an optimizer).
    groups: BTreeMap<u64, Vec<String>>,
}

/// Lines with the same words before the first number, name or reason are one kind:
/// `.hb: too few harmonics` of `.hb: too few harmonics (order=3): with order=7, out would ...`.
fn key(line: &str) -> &str {
    let from = line.find(": ").map_or(0, |i| i + 2);
    let end = (line[from..])
        .find(|c: char| c == '(' || c == ';' || c == ':' || c == '=' || c.is_ascii_digit())
        .map_or(line.len(), |i| from + i);
    line[..end].trim_end()
}

impl Warnings {
    pub fn add(&mut self, run: u64, group: Option<u64>, notices: &[String]) {
        self.runs += 1;
        let mut seen: Vec<&str> = Vec::new();
        let texts = || notices.iter().filter_map(|n| n.strip_prefix("WARNING: "));
        let cause = texts().any(|t| !t.contains(FOLLOWS));
        for text in texts().filter(|t| !(cause && t.contains(FOLLOWS))) {
            if let Some(g) = group {
                let all = self.groups.entry(g).or_default();
                if !all.iter().any(|t| t == text) {
                    all.push(text.to_string());
                }
            }
            let key = key(text);
            // once per run
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            match self.kinds.iter_mut().find(|k| k.key == key) {
                Some(k) => k.runs += 1,
                None => self.kinds.push(Kind {
                    key: key.into(),
                    text: text.into(),
                    first: run,
                    runs: 1,
                }),
            }
        }
    }

    /// The lines of one group.
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    pub fn of(&self, group: u64) -> &[String] {
        self.groups.get(&group).map_or(&[], Vec::as_slice)
    }

    /// One line per kind, the most frequent first.
    pub fn summary(&self) -> Vec<String> {
        let mut all: Vec<&Kind> = self.kinds.iter().collect();
        all.sort_by_key(|k| (std::cmp::Reverse(k.runs), k.first));
        let mut out: Vec<String> = (all.iter().take(MOST))
            .map(|k| {
                format!(
                    "{} of {} runs have a WARNING, first run {}: {}",
                    k.runs, self.runs, k.first, k.text
                )
            })
            .collect();
        if all.len() > MOST {
            out.push(format!(
                "{} more kinds of WARNING are in the journal",
                all.len() - MOST
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_per_kind() {
        let hb = |n: u32| {
            format!("WARNING: .hb: too few harmonics (order={n}): with order=62, out would change")
        };
        let slope = "WARNING: .meas hb x: slope not checked: there is only one level".to_string();
        let mut w = Warnings::default();
        w.add(0, Some(1), &["NOTICE: nothing".into()]);
        w.add(1, Some(1), &[hb(3), hb(4)]);
        w.add(2, Some(2), &[slope.clone(), hb(5)]);
        w.add(3, Some(2), std::slice::from_ref(&slope));
        w.add(4, Some(2), std::slice::from_ref(&slope));
        let s = w.summary();
        assert_eq!(s.len(), 2, "{s:?}");
        assert_eq!(
            s[0],
            "3 of 5 runs have a WARNING, first run 2: .meas hb x: slope not checked: there is only \
             one level"
        );
        assert!(
            s[1].starts_with("2 of 5 runs have a WARNING, first run 1: .hb: too few harmonics")
        );
        assert_eq!((w.of(1).len(), w.of(2).len(), w.of(3).len()), (2, 2, 0));
        let mut f = Warnings::default();
        let follows = format!("WARNING: .meas hb x: {FOLLOWS}: the value is an estimate");
        f.add(0, Some(0), &[hb(3), follows.clone()]);
        assert_eq!((f.summary().len(), f.of(0).len()), (1, 1));
        f.add(1, Some(1), &[follows]);
        assert_eq!((f.summary().len(), f.of(1).len()), (2, 1));
        for k in 0..9u8 {
            let c = char::from(b'a' + k);
            w.add(5, None, &[format!("WARNING: {c}{c}: a kind {c}")]);
        }
        assert_eq!(w.summary().len(), 9);
        assert!(w.summary()[8].starts_with("3 more kinds"));
    }
}

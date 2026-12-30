//! Diagnostics sink with feature keys. Diagnostics are deduplicated (a card
//! instantiated in many subcircuit instances reports once); every recognised construct is also
//! counted as a feature key for the coverage report.

use std::collections::{BTreeMap, HashSet};

use fs_ir::SrcLoc;

use crate::{Diagnostic, Severity};

type SeenKey = (String, Option<(u32, u32)>, String);

#[derive(Clone, Debug, Default)]
pub struct Diags {
    pub list: Vec<Diagnostic>,
    seen: HashSet<SeenKey>,
    /// Feature key -> number of uses (native constructs and declines alike).
    pub features: BTreeMap<String, u32>,
    /// The deck is a schematic: the line of the sheet for each line of its netlist, which is what
    /// cards carry. Messages about the deck file name the sheet's line ([`crate::asc`]).
    pub(crate) sheet: Option<std::sync::Arc<Vec<u32>>>,
}

impl Diags {
    /// `loc` as the user sees it.
    fn shown(&self, loc: Option<SrcLoc>) -> Option<SrcLoc> {
        let mut l = loc?;
        if let (0, Some(m)) = (l.file, &self.sheet) {
            l.line = (l.line as usize)
                .checked_sub(1)
                .and_then(|i| m.get(i))
                .map_or(1, |n| *n);
        }
        Some(l)
    }

    pub fn push(
        &mut self,
        severity: Severity,
        key: impl Into<String>,
        loc: Option<SrcLoc>,
        message: impl Into<String>,
    ) {
        let loc = self.shown(loc);
        self.push_shown(severity, key.into(), loc, message.into());
    }

    fn push_shown(
        &mut self,
        severity: Severity,
        key: String,
        loc: Option<SrcLoc>,
        message: String,
    ) {
        let k = (key.clone(), loc.map(|l| (l.file, l.line)), message.clone());
        if !self.seen.insert(k) {
            return;
        }
        if severity >= Severity::Warning {
            *self.features.entry(key.clone()).or_insert(0) += 1;
        }
        self.list.push(Diagnostic {
            severity,
            key,
            loc,
            message,
        });
    }

    /// Count one use of the feature `key`. A key already counted is looked up by `&str`, so a
    /// literal key allocates only on its first use.
    pub fn feature<K: AsRef<str> + Into<String>>(&mut self, key: K) {
        match self.features.get_mut(key.as_ref()) {
            Some(n) => *n += 1,
            None => {
                self.features.insert(key.into(), 1);
            }
        }
    }

    /// Adds the messages and counts of `other` as if they had been reported here: the messages
    /// of circuits elaborated one by one join to those of elaborating them in a row.
    pub fn absorb(&mut self, other: Diags) {
        // `push` counts the messages it keeps, so only the plain counts are added here
        let mut plain = other.features;
        self.sheet = self.sheet.take().or(other.sheet);
        for d in other.list {
            if d.severity >= Severity::Warning
                && let Some(n) = plain.get_mut(&d.key)
            {
                *n -= 1;
            }
            self.push_shown(d.severity, d.key, d.loc, d.message);
        }
        for (k, n) in plain.into_iter().filter(|(_, n)| *n > 0) {
            *self.features.entry(k).or_insert(0) += n;
        }
    }

    pub fn worst(&self) -> Option<Severity> {
        self.list.iter().map(|d| d.severity).max()
    }
}

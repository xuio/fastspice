//! Test-only helpers shared by the fastspice test suites.
//!
//! [`Worst`] is the one worst-error accumulator the comparison tests use. A plain
//! `if e > worst { worst = e }` loop (or `fs_spec::fmax(worst, e)`, which is `a > b ? a : b`)
//! is false for NaN, so a column that turns NaN — or a reference that is NaN — silently passes.
//! [`Worst`] instead records every non-finite error and fails on it, and it fails when fewer
//! comparisons were made than the caller expects, so a renamed column or an empty fixture
//! cannot turn a comparison into a pass.

use std::fmt::Debug;

/// NaN/Inf-safe worst-error accumulator with a compared-count check.
///
/// `L` is the location reported with the worst error (a time point, a bias tuple, a label).
#[derive(Debug, Clone)]
pub struct Worst<L> {
    worst: f64,
    at: Option<L>,
    n: usize,
    bad: usize,
    first_bad: Option<(f64, L)>,
}

impl<L: Clone + Debug> Default for Worst<L> {
    fn default() -> Self {
        Self::new()
    }
}

impl<L: Clone + Debug> Worst<L> {
    pub fn new() -> Self {
        Worst {
            worst: 0.0,
            at: None,
            n: 0,
            bad: 0,
            first_bad: None,
        }
    }

    /// Record one error `e` (expected `>= 0`) at `at`. A NaN or infinite `e` is remembered as
    /// a failure; it never becomes "smaller than the worst".
    pub fn add(&mut self, e: f64, at: L) {
        self.n += 1;
        if !e.is_finite() {
            self.bad += 1;
            if self.first_bad.is_none() {
                self.first_bad = Some((e, at));
            }
            return;
        }
        if self.at.is_none() || e > self.worst {
            self.worst = e;
            self.at = Some(at);
        }
    }

    /// Fold another accumulator into this one (e.g. per-column into per-deck).
    pub fn merge(&mut self, o: Worst<L>) {
        self.n += o.n;
        self.bad += o.bad;
        if self.first_bad.is_none() {
            self.first_bad = o.first_bad;
        }
        if let Some(at) = o.at {
            if self.at.is_none() || o.worst > self.worst {
                self.worst = o.worst;
                self.at = Some(at);
            }
        }
    }

    /// Number of errors recorded (finite or not).
    pub fn count(&self) -> usize {
        self.n
    }

    /// Number of non-finite errors recorded.
    pub fn nonfinite(&self) -> usize {
        self.bad
    }

    /// The worst finite error so far and where (no checks; for printing in a loop).
    pub fn peek(&self) -> (f64, Option<&L>) {
        (self.worst, self.at.as_ref())
    }

    /// Checked result: panics if any recorded error was NaN/Inf or if fewer than `min_n`
    /// (`>= 1`) errors were recorded; otherwise returns the worst error and its location.
    #[track_caller]
    pub fn result(&self, what: &str, min_n: usize) -> (f64, L) {
        assert!(min_n >= 1, "{what}: min_n must be >= 1");
        if let Some((e, at)) = &self.first_bad {
            panic!(
                "{what}: {} of {} compared errors are not finite (first: {e} at {at:?})",
                self.bad, self.n
            );
        }
        assert!(
            self.n >= min_n,
            "{what}: only {} values compared, expected at least {min_n}",
            self.n
        );
        let at = self
            .at
            .clone()
            .expect("n >= 1 finite errors has a location");
        (self.worst, at)
    }

    /// [`Worst::result`] plus `worst < bound`.
    #[track_caller]
    pub fn assert_below(&self, what: &str, min_n: usize, bound: f64) -> (f64, L) {
        let (e, at) = self.result(what, min_n);
        assert!(
            e < bound,
            "{what}: worst {e:e} >= bound {bound:e} at {at:?}"
        );
        (e, at)
    }
}

/// Fails unless `got >= min` (columns, decks, cases actually compared).
#[track_caller]
pub fn require_compared(what: &str, kind: &str, got: usize, min: usize) {
    assert!(
        got >= min,
        "{what}: only {got} {kind} compared, expected at least {min}"
    );
}

/// Running maximum for scalar `worst = max(worst, e)` folds that cannot carry a location: a
/// non-finite `e` makes the result `+inf` for good (`inf > x` stays true for every finite `x`),
/// so any later `assert!(worst < tol)` fails. Prefer [`Worst`] where a count is known.
pub fn nan_max(worst: f64, e: f64) -> f64 {
    if !e.is_finite() || worst == f64::INFINITY {
        return f64::INFINITY;
    }
    if e > worst { e } else { worst }
}

/// `max(d - floor, 0)` that keeps NaN: `fs_spec::fmax(NaN - floor, 0.0)` is `0.0`, which turns a
/// NaN difference into a perfect match. Use this for "error above a floor" terms.
pub fn over_floor(d: f64, floor: f64) -> f64 {
    if d.is_nan() {
        return d;
    }
    let x = d - floor;
    if x > 0.0 { x } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finite_worst_and_location() {
        let mut w = Worst::new();
        for (i, e) in [0.1, 0.5, 0.2].into_iter().enumerate() {
            w.add(e, i);
        }
        assert_eq!(w.result("t", 3), (0.5, 1));
    }

    #[test]
    #[should_panic(expected = "not finite")]
    fn nan_fails_even_if_not_last() {
        let mut w = Worst::new();
        w.add(0.1, 0);
        w.add(f64::NAN, 1);
        w.add(0.2, 2);
        w.result("t", 1);
    }

    #[test]
    #[should_panic(expected = "not finite")]
    fn inf_fails() {
        let mut w = Worst::new();
        w.add(f64::INFINITY, 0);
        w.result("t", 1);
    }

    #[test]
    #[should_panic(expected = "only 2 values compared")]
    fn too_few_fails() {
        let mut w = Worst::new();
        w.add(0.0, 0);
        w.add(0.0, 1);
        w.result("t", 3);
    }

    #[test]
    #[should_panic(expected = "only 0 values compared")]
    fn empty_fails() {
        let w: Worst<usize> = Worst::new();
        w.result("t", 1);
    }

    #[test]
    fn merge_keeps_nan_and_max() {
        let mut a = Worst::new();
        a.add(0.3, "a");
        let mut b = Worst::new();
        b.add(0.4, "b");
        b.add(f64::NAN, "b2");
        a.merge(b);
        assert_eq!(a.count(), 3);
        assert_eq!(a.nonfinite(), 1);
        assert_eq!(a.peek().0, 0.4);
    }

    #[test]
    fn nan_max_is_sticky() {
        let mut w = 0.0;
        for e in [0.1, f64::NAN, 0.2] {
            w = nan_max(w, e);
        }
        assert_eq!(w, f64::INFINITY);
        assert_eq!(nan_max(nan_max(0.0, 0.3), 0.1), 0.3);
    }

    #[test]
    fn over_floor_keeps_nan() {
        assert!(over_floor(f64::NAN, 1.0).is_nan());
        assert_eq!(over_floor(0.5, 1.0), 0.0);
        assert_eq!(over_floor(3.0, 1.0), 2.0);
    }

    #[test]
    #[should_panic(expected = ">= bound")]
    fn bound_fails() {
        let mut w = Worst::new();
        w.add(2.0, ());
        w.assert_below("t", 1, 1.0);
    }
}

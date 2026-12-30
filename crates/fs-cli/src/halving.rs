//! Plain halving between a level that is good and one that is bad: the search of
//! `fastspice emc` (lowest failing level) and of `fastspice level`.
//!
//! The next level is the middle of the two, rounded to the digits a person would write. How far a
//! result is from its limit has no influence on it.

/// When two levels are close enough.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Near {
    /// The larger is at most this many times the smaller (levels above 0).
    Ratio(f64),
    /// Largest difference.
    Gap(f64),
}

/// ... and the search ends after this many halvings.
const HALVINGS: usize = 16;

#[derive(Clone, Debug)]
pub struct Halving {
    /// The good level nearest to `bad`; 0 may stand for "none".
    pub good: f64,
    pub bad: f64,
    near: Near,
    digits: usize,
    left: usize,
}

impl Halving {
    /// `good` may lie above or below `bad`. `digits`: significant digits of the levels.
    pub fn new(good: f64, bad: f64, near: Near, digits: usize) -> Halving {
        Halving {
            good,
            bad,
            near,
            digits,
            left: HALVINGS,
        }
    }

    /// Whether the two levels are close enough.
    pub fn done(&self) -> bool {
        let lo = fs_spec::fmin(self.good, self.bad);
        let hi = fs_spec::fmax(self.good, self.bad);
        match self.near {
            Near::Ratio(r) => lo > 0.0 && hi <= lo * r,
            Near::Gap(d) => hi - lo <= d,
        }
    }

    /// The next level; `None`: the search is over.
    pub fn next_level(&mut self) -> Option<f64> {
        if self.left == 0 || self.done() {
            return None;
        }
        self.left -= 1;
        let level = rounded(0.5 * (self.good + self.bad), self.digits);
        let lo = fs_spec::fmin(self.good, self.bad);
        let hi = fs_spec::fmax(self.good, self.bad);
        (level > lo && level < hi).then_some(level)
    }

    /// What `level` turned out to be; `None`: neither, which ends the search.
    pub fn take(&mut self, level: f64, bad: Option<bool>) {
        match bad {
            Some(true) => self.bad = level,
            Some(false) => self.good = level,
            None => self.left = 0,
        }
    }
}

/// A level as one would write it.
fn rounded(v: f64, digits: usize) -> f64 {
    format!("{v:.*e}", digits.saturating_sub(1))
        .parse()
        .unwrap_or(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(mut h: Halving, bad: impl Fn(f64) -> bool) -> (Halving, Vec<f64>) {
        let mut seen = Vec::new();
        while let Some(l) = h.next_level() {
            seen.push(l);
            h.take(l, Some(bad(l)));
        }
        (h, seen)
    }

    #[test]
    fn halves_up_and_down() {
        let (h, seen) = find(Halving::new(10.0, 20.0, Near::Ratio(1.05), 3), |l| {
            l >= 13.0
        });
        assert_eq!(seen, [15.0, 12.5, 13.8, 13.2, 12.8]);
        assert_eq!((h.good, h.bad), (12.8, 13.2));
        assert!(h.done());
        // below 0, and from above
        let (h, seen) = find(Halving::new(0.0, -10.0, Near::Gap(1.0), 6), |l| l <= -3.0);
        assert_eq!(seen, [-5.0, -2.5, -3.75, -3.125]);
        assert_eq!((h.good, h.bad), (-2.5, -3.125));
        // the digits end it, or the number of halvings
        let (h, seen) = find(Halving::new(1.0, 1.01, Near::Gap(0.0), 3), |_| true);
        assert!(seen.is_empty() && !h.done());
        let (_, seen) = find(Halving::new(0.0, 1.0, Near::Ratio(1.05), 3), |_| true);
        assert_eq!(seen.len(), 16);
        // a level without a result
        let mut h = Halving::new(1.0, 2.0, Near::Gap(0.1), 3);
        assert_eq!(h.next_level(), Some(1.5));
        h.take(1.5, None);
        assert_eq!((h.next_level(), h.good, h.bad), (None, 1.0, 2.0));
    }
}

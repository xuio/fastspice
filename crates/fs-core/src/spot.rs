//! The G24 fallback of a transient run: a G6 stop ("Timestep too small", a
//! rescue budget) within one `maxstep` of a G24 floor retry is answered by one replay of the run
//! with G24 off from that retry on (there: the G23 reject goes to the Def Con raise, as with
//! `.options fs_g24=0`).
//!
//! The floor retry can leave the solution where no step converges any more, some accepted points
//! before the stop, so switching G24 off at the stop is too late, and the state at the retry is
//! gone. The run is deterministic: a replay reaches the retry with the same bits. [`SpotSink`]
//! stands between the run and the caller's sink and keeps the rows since the retry back until a
//! `maxstep` has passed; the stop drops them, the replay passes over the rows the sink already has.
//! The sink sees one uninterrupted analysis.
//!
//! Bound: one replay per run (G24 stays off from the spot on, so no second stop can be G24's),
//! at most [`HOLD_VALUES`] held values. A run without a G24 retry pays one branch per point.

use fs_ir::output::{RowFlags, RowMeta, RowSink};

/// The most output values held back (32 MB); beyond it the rows are passed on and the spot is
/// given up: a stop then ends the run as before.
const HOLD_VALUES: usize = 1 << 22;

pub(crate) struct SpotSink<'a> {
    sink: &'a mut dyn RowSink,
    /// The accepted-point count at the first G24 retry whose rows are all still held, and the
    /// time its window ends (one `maxstep` after the last retry).
    open: Option<(u64, f64)>,
    /// The time of that first retry.
    t0: f64,
    held: Vec<(f64, RowFlags)>,
    values: Vec<f64>,
    /// Rows the sink has; in a replay, the rows still to pass over.
    sent: u64,
    skip: u64,
    /// The replay: G24 is off from this accepted-point count on.
    off_from: Option<u64>,
    /// `restart` calls the sink has; in a replay, those still to pass over.
    restarts: u32,
    skip_restarts: u32,
}

impl<'a> SpotSink<'a> {
    pub fn new(sink: &'a mut dyn RowSink) -> Self {
        SpotSink {
            sink,
            open: None,
            t0: 0.0,
            held: Vec::new(),
            values: Vec::new(),
            sent: 0,
            skip: 0,
            off_from: None,
            restarts: 0,
            skip_restarts: 0,
        }
    }

    /// G24 may retry the attempt after `points` accepted points.
    pub fn g24_on(&self, points: u64) -> bool {
        self.off_from.is_none_or(|p| points < p)
    }

    /// A G24 floor retry from the accepted point `points` at time `t`.
    pub fn retry(&mut self, points: u64, t: f64, maxstep: f64) {
        if self.off_from.is_some() {
            return;
        }
        let from = match self.open {
            Some((from, _)) => from,
            None => {
                self.t0 = t;
                points
            }
        };
        self.open = Some((from, t + maxstep));
    }

    /// An accepted point at time `t`, before its row.
    #[inline]
    pub fn accepted(&mut self, t: f64) {
        if let Some((_, end)) = self.open {
            if t > end || self.values.len() >= HOLD_VALUES {
                self.release();
            }
        }
    }

    /// Passes the held rows on and closes the window.
    pub fn release(&mut self) {
        self.open = None;
        let n = if self.held.is_empty() {
            0
        } else {
            self.values.len() / self.held.len()
        };
        for (k, (x, f)) in self.held.drain(..).enumerate() {
            self.sink.row_flags(x, &self.values[k * n..(k + 1) * n], f);
            self.sent += 1;
        }
        self.values.clear();
    }

    /// The run stopped: true when the stop is within a window, once. The caller then runs the
    /// analysis again from the start into this sink.
    pub fn replay(&mut self) -> bool {
        let Some((from, _)) = self.open.take() else {
            return false;
        };
        self.held.clear();
        self.values.clear();
        self.off_from = Some(from);
        self.skip = self.sent;
        self.skip_restarts = self.restarts;
        true
    }

    /// The time of the retry the replay switched G24 off at.
    pub fn replayed(&self) -> Option<f64> {
        self.off_from.map(|_| self.t0)
    }
}

impl RowSink for SpotSink<'_> {
    fn begin(&mut self, analysis: &str, columns: &[String]) {
        if self.off_from.is_none() {
            self.sink.begin(analysis, columns);
        }
    }
    fn meta(&mut self, meta: &RowMeta) {
        if self.off_from.is_none() {
            self.sink.meta(meta);
        }
    }
    fn row(&mut self, scale: f64, values: &[f64]) {
        self.row_flags(scale, values, RowFlags::default());
    }
    fn row_flags(&mut self, scale: f64, values: &[f64], flags: RowFlags) {
        if self.skip > 0 {
            self.skip -= 1;
        } else if self.open.is_some() {
            self.held.push((scale, flags));
            self.values.extend_from_slice(values);
        } else {
            self.sent += 1;
            self.sink.row_flags(scale, values, flags);
        }
    }
    /// Not held back: the rows before it are void in the replay as well, which gives up an open
    /// window.
    fn restart(&mut self) {
        if self.skip_restarts > 0 {
            self.skip_restarts -= 1;
        } else {
            self.release();
            self.restarts += 1;
            self.sink.restart();
        }
    }
    fn end(&mut self) {
        self.release();
        self.sink.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs_ir::output::Waveforms;

    /// One run of 40 points, a G24 retry at each point of `retries` (when allowed), a stop at
    /// `stop` (when G24 is on there); each value names the point and whether G24 was off.
    fn run(s: &mut SpotSink<'_>, retries: &[u64], stop: Option<u64>) -> bool {
        s.begin("tran", &["x".into()]);
        for k in 0..40u64 {
            let t = k as f64;
            if retries.contains(&k) && s.g24_on(k) {
                s.retry(k, t, 5.0);
            }
            if stop == Some(k) && s.g24_on(k) {
                return false;
            }
            s.accepted(t);
            let off = !s.g24_on(k);
            s.row_flags(t, &[t + if off { 0.5 } else { 0.0 }], RowFlags::default());
        }
        s.end();
        true
    }

    #[test]
    fn a_stop_in_the_window_replays_from_the_first_held_retry() {
        let mut w = Waveforms::default();
        let mut s = SpotSink::new(&mut w);
        // the window of 3 closes at 9; 20 and 23 are one spot, the stop at 26 is in it
        let retries = [3, 20, 23];
        assert!(!run(&mut s, &retries, Some(26)));
        assert!(s.replay());
        assert!(run(&mut s, &retries, Some(26)));
        assert_eq!(s.replayed(), Some(20.0));
        // no second replay
        assert!(!s.replay());
        let t: Vec<f64> = (0..40).map(f64::from).collect();
        assert_eq!(w.scale, t);
        let x: Vec<f64> = (0..40)
            .map(|k| f64::from(k) + if k >= 20 { 0.5 } else { 0.0 })
            .collect();
        assert_eq!(w.data[0], x);
    }

    #[test]
    fn a_stop_outside_a_window_is_final() {
        let mut w = Waveforms::default();
        let mut s = SpotSink::new(&mut w);
        assert!(!run(&mut s, &[3], Some(26)));
        assert!(!s.replay());
        assert_eq!(w.scale.len(), 26);
        // no retry: nothing is held
        let mut w = Waveforms::default();
        let mut s = SpotSink::new(&mut w);
        assert!(run(&mut s, &[], None) && s.replayed().is_none());
        assert_eq!(w.scale.len(), 40);
    }
}

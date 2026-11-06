//! FSSPEC-2 state (ITER-RESEARCH section 8), maintained in every spec version and
//! used by `SpecVersion::Fs2` (`tran.rs`, `newton.rs`):
//! - [`AcceptHistory`]: the last two accepted solutions and times (S2 linear predictor);
//! - [`FailHistory`]: Newton failures per analysis (COOL: no iteration-1 acceptance within
//!   [`COOL_POINTS`] accepted points of a Newton failure; early-LTE aborts do not count);
//! - the LTE estimate from the current S0 states at any iteration (`Engine::lte_now`, S3 ELTE);
//! - `Engine::consistency` over the nonlinear groups (`Group::consistency`, S1 LDA);
//! - load/solve counters and the v2 counters in `RunStats`.

/// The FSSPEC-2 constants live in fs-spec (spec constants are fs-spec's).
pub use fs_spec::fs2::{COOL_POINTS, ELTE_FALSE_FACTOR, ELTE_RATIO};

/// The last three accepted solutions `x_n`, `x_{n-1}`, `x_{n-2}` and the times of the last two
/// (`x_nm2` is read only by the node-voltage LTE, `VLte` in tran.rs, it shares this history
/// instead of copying its own).
// cache-line (64 B) alignment; recovers an M4 wall-time loss from layout shifts (bit-identical).
#[repr(align(64))]
pub(crate) struct AcceptHistory {
    pub x_n: Vec<f64>,
    pub x_nm1: Vec<f64>,
    pub x_nm2: Vec<f64>,
    pub t_n: f64,
    pub t_nm1: f64,
    /// Accepted points recorded (the predictor needs two).
    pub count: u64,
}

impl AcceptHistory {
    pub fn new(n: usize) -> Self {
        AcceptHistory {
            x_n: vec![0.0; n],
            x_nm1: vec![0.0; n],
            x_nm2: vec![0.0; n],
            t_n: 0.0,
            t_nm1: 0.0,
            count: 0,
        }
    }

    /// Record an accepted point (no allocation: the buffers rotate).
    pub fn push(&mut self, t: f64, x: &[f64]) {
        std::mem::swap(&mut self.x_nm1, &mut self.x_nm2);
        std::mem::swap(&mut self.x_n, &mut self.x_nm1);
        self.x_n.copy_from_slice(x);
        self.t_nm1 = self.t_n;
        self.t_n = t;
        self.count += 1;
    }

    /// True once two points are recorded ([`AcceptHistory::predict`] writes then).
    pub fn can_predict(&self) -> bool {
        self.count >= 2
    }

    /// FSSPEC-2 S2: `x_pred = x_n + (t - t_n)/(t_n - t_{n-1}) * (x_n - x_{n-1})`, in this
    /// operation order per unknown. `false` (and `out` untouched) with fewer than two points.
    pub fn predict(&self, t: f64, out: &mut [f64]) -> bool {
        if self.count < 2 {
            return false;
        }
        let r = (t - self.t_n) / (self.t_n - self.t_nm1);
        for (k, o) in out.iter_mut().enumerate() {
            *o = self.x_n[k] + r * (self.x_n[k] - self.x_nm1[k]);
        }
        true
    }
}

/// Newton failures of one analysis (iteration limit, singular matrix, evaluation error).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FailHistory {
    pub failures: u64,
    /// Accepted-point count at the last failure.
    pub last_point: Option<u64>,
    pub last_t: f64,
}

impl FailHistory {
    pub fn record(&mut self, points: u64, t: f64) {
        self.failures += 1;
        self.last_point = Some(points);
        self.last_t = t;
    }

    /// COOL: iteration-1 acceptance is off while fewer than `COOL_POINTS` points have been
    /// accepted since the last Newton failure.
    pub fn cool(&self, points: u64) -> bool {
        self.last_point.is_some_and(|p| points - p < COOL_POINTS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn predictor_is_linear_extrapolation() {
        let mut h = AcceptHistory::new(2);
        let mut out = [9.0, 9.0];
        h.push(1.0, &[0.0, 1.0]);
        assert!(!h.predict(2.0, &mut out));
        assert_eq!(out, [9.0, 9.0]);
        h.push(2.0, &[1.0, 3.0]);
        assert!(h.predict(3.0, &mut out));
        assert_eq!(out, [2.0, 5.0]);
        assert!(h.predict(2.5, &mut out));
        assert_eq!(out, [1.5, 4.0]);
    }

    #[test]
    fn history_keeps_three_points() {
        let mut h = AcceptHistory::new(2);
        for (t, x) in [
            (1.0, [0.0, 1.0]),
            (2.0, [1.0, 3.0]),
            (3.0, [2.0, 5.0]),
            (4.0, [4.0, 6.0]),
        ] {
            h.push(t, &x);
        }
        assert_eq!(h.x_n, [4.0, 6.0]);
        assert_eq!(h.x_nm1, [2.0, 5.0]);
        assert_eq!(h.x_nm2, [1.0, 3.0]);
        assert_eq!((h.t_n, h.t_nm1, h.count), (4.0, 3.0, 4));
    }

    #[test]
    fn cool_window() {
        let mut f = FailHistory::default();
        assert!(!f.cool(0));
        f.record(10, 1e-6);
        assert!(f.cool(10));
        assert!(f.cool(25));
        assert!(!f.cool(26));
        assert_eq!(f.failures, 1);
    }
}

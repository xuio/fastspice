//! Tables with straight lines between the points.

/// A function given by points: straight lines between them, `lo` and `hi` the slopes before the
/// first and after the last point. At least 2 points, `x` strictly rising.
#[derive(Clone, Debug, PartialEq)]
pub struct Pwl {
    pub x: Vec<f64>,
    pub y: Vec<f64>,
    pub lo: f64,
    pub hi: f64,
}

impl Pwl {
    /// Constant beyond the ends.
    pub fn held(x: Vec<f64>, y: Vec<f64>) -> Pwl {
        assert!(x.len() >= 2 && x.len() == y.len());
        Pwl {
            x,
            y,
            lo: 0.0,
            hi: 0.0,
        }
    }

    /// A current over a voltage: the last slope goes on beyond an end when it is passive (current
    /// rises with voltage), otherwise the end value is held. Returns also the slopes that were not
    /// continued (0 = none). An active end slope would create a second operating point far outside.
    pub fn current(x: Vec<f64>, y: Vec<f64>) -> (Pwl, [f64; 2]) {
        let mut p = Pwl::held(x, y);
        let n = p.x.len();
        let s = [p.slope(0), p.slope(n - 2)];
        let pick = |s: f64| if s > 0.0 { (s, 0.0) } else { (0.0, s) };
        let (a, b) = (pick(s[0]), pick(s[1]));
        (p.lo, p.hi) = (a.0, b.0);
        (p, [a.1, b.1])
    }

    /// Slope of the interval `i`.
    pub fn slope(&self, i: usize) -> f64 {
        (self.y[i + 1] - self.y[i]) / (self.x[i + 1] - self.x[i])
    }

    /// Value and slope at `v`; at a point the interval above counts.
    pub fn at(&self, v: f64) -> (f64, f64) {
        let n = self.x.len();
        if v < self.x[0] {
            return (self.y[0] + self.lo * (v - self.x[0]), self.lo);
        }
        if v >= self.x[n - 1] {
            return (self.y[n - 1] + self.hi * (v - self.x[n - 1]), self.hi);
        }
        let i = below(&self.x, v);
        let g = self.slope(i);
        (self.y[i] + g * (v - self.x[i]), g)
    }

    /// The same function of `-x` (a table over "supply minus pad" as one over "pad minus supply").
    pub(crate) fn mirror(mut x: Vec<f64>, mut y: Vec<f64>) -> (Vec<f64>, Vec<f64>) {
        x.reverse();
        y.reverse();
        x.iter_mut().for_each(|v| *v = -*v);
        (x, y)
    }
}

/// The largest `i <= n - 2` with `x[i] <= v` (0 if there is none), by bisection.
pub(crate) fn below(x: &[f64], v: f64) -> usize {
    let (mut a, mut b) = (0, x.len() - 1);
    while b - a > 1 {
        let m = a + (b - a) / 2;
        if x[m] <= v {
            a = m;
        } else {
            b = m;
        }
    }
    a
}

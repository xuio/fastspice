//! Parameters of a search: ranges, preferred-number grids, and the unit box all points live in.

use super::simplex::clip;

/// Preferred numbers of IEC 60063.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Series {
    E3,
    E6,
    E12,
    E24,
    E48,
    E96,
    E192,
}

/// E24 (two digits); E12, E6 and E3 are every second, fourth and eighth of them.
const E24: [u32; 24] = [
    10, 11, 12, 13, 15, 16, 18, 20, 22, 24, 27, 30, 33, 36, 39, 43, 47, 51, 56, 62, 68, 75, 82, 91,
];

impl Series {
    pub const NAMES: &'static str = "E3, E6, E12, E24, E48, E96, E192";

    pub fn parse(s: &str) -> Option<Series> {
        Some(match s.to_ascii_uppercase().as_str() {
            "E3" => Series::E3,
            "E6" => Series::E6,
            "E12" => Series::E12,
            "E24" => Series::E24,
            "E48" => Series::E48,
            "E96" => Series::E96,
            "E192" => Series::E192,
            _ => return None,
        })
    }

    /// One decade as three-digit integers (100 to 999), ascending.
    pub fn decade(self) -> Vec<u32> {
        let two = |step: usize| E24.iter().step_by(step).map(|v| v * 10).collect();
        // 10^(i/192) rounded to three digits; 9.20 instead of 9.19 is the standard's exception
        let three = |step: usize| {
            (0..192)
                .step_by(step)
                .map(|i| match i {
                    185 => 920,
                    _ => (100.0 * fs_libm::pow(10.0, i as f64 / 192.0) + 0.5) as u32,
                })
                .collect()
        };
        match self {
            Series::E3 => two(8),
            Series::E6 => two(4),
            Series::E12 => two(2),
            Series::E24 => two(1),
            Series::E48 => three(4),
            Series::E96 => three(2),
            Series::E192 => three(1),
        }
    }

    /// The values from `min` to `max` (both included, `min > 0`), ascending. Each is the f64
    /// nearest to its decimal text.
    pub(crate) fn values(self, min: f64, max: f64) -> Vec<f64> {
        let decade = self.decade();
        // a limit typed as "4.7n" may be read one bit off the series value
        let (lo, hi) = (min * (1.0 - 1e-12), max * (1.0 + 1e-12));
        let mut out = vec![];
        for e in exponent(min) - 3..=exponent(max) - 1 {
            for m in &decade {
                let v = decimal(i64::from(*m), e);
                if v >= lo && v <= hi {
                    out.push(v);
                }
            }
        }
        out
    }
}

/// Which values a parameter may take.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// Any value; `log` = the search scale, `None` = logarithmic for min > 0 and max/min >= 10.
    Continuous {
        log: Option<bool>,
    },
    Integer,
    Series(Series),
}

/// One parameter: its name, the grid or range, and the start point.
#[derive(Clone, Debug)]
pub struct Param {
    pub name: String,
    axis: Axis,
    /// The lowest and the highest value as given.
    ends: (f64, f64),
    /// Unit coordinate of the start point, without a start value the middle of the range.
    pub(super) start: f64,
    /// The start value was moved to this neighbouring grid value.
    pub start_moved: Option<f64>,
}

#[derive(Clone, Debug)]
enum Axis {
    Continuous {
        lo: f64,
        hi: f64,
        log: bool,
    },
    Integer {
        lo: f64,
        levels: usize,
    },
    List(Vec<f64>),
    /// The numbers 0, 1, ... of things that have no order.
    Choice(usize),
}

/// The decimal exponent of a finite value other than 0.
fn exponent(v: f64) -> i32 {
    let s = format!("{v:e}");
    s[s.find('e').map_or(s.len(), |i| i + 1)..]
        .parse()
        .unwrap_or(0)
}

/// The f64 nearest to n * 10^e.
fn decimal(n: i64, e: i32) -> f64 {
    format!("{n}e{e}").parse().unwrap_or(f64::NAN)
}

/// Eight digits, the last one counted from the decimal exponent `e`.
fn eight_digits(v: f64, e: i32) -> f64 {
    let n = (v / decimal(1, e - 7) + 0.5).floor();
    decimal(n as i64, e - 7)
}

impl Param {
    /// A parameter between `min` and `max`.
    pub fn range(
        name: &str,
        min: f64,
        max: f64,
        start: Option<f64>,
        kind: Kind,
    ) -> Result<Param, String> {
        let err = |m: String| Err(format!("{name}: {m}"));
        if !(min.is_finite() && max.is_finite()) {
            return err("min and max must be finite numbers".into());
        }
        if min > max {
            return err(format!("min {min} is larger than max {max}"));
        }
        if min == max {
            return err(format!(
                "min and max are both {min}: nothing to search, write the value into the deck"
            ));
        }
        let axis = match kind {
            Kind::Continuous { log } => {
                if log == Some(true) && min <= 0.0 {
                    return err("log = true needs min > 0".into());
                }
                Axis::Continuous {
                    lo: min,
                    hi: max,
                    log: log.unwrap_or(min > 0.0 && max / min >= 10.0),
                }
            }
            Kind::Integer => {
                let (lo, hi) = (min.ceil(), max.floor());
                if lo.abs() > 1e15 || hi.abs() > 1e15 {
                    return err("an integer range ends at 1e15".into());
                }
                Axis::Integer {
                    lo,
                    levels: if hi < lo { 0 } else { (hi - lo) as usize + 1 },
                }
            }
            Kind::Series(s) => {
                if min <= 0.0 {
                    return err("a series needs min > 0".into());
                }
                Axis::List(s.values(min, max))
            }
        };
        if let Some(v) = start
            && !(v >= min && v <= max)
        {
            return err(format!(
                "start {v} is outside the range from {min} to {max}"
            ));
        }
        Param::new(name, axis, (min, max), start)
    }

    /// A parameter with its own list of values.
    pub fn list(name: &str, values: &[f64], start: Option<f64>) -> Result<Param, String> {
        if values.iter().any(|v| !v.is_finite()) {
            return Err(format!("{name}: the values must be finite numbers"));
        }
        // + 0.0: no negative zero
        let mut v: Vec<f64> = values.iter().map(|v| v + 0.0).collect();
        v.sort_by(f64::total_cmp);
        if let Some(w) = v.windows(2).find(|w| w[0] == w[1]) {
            return Err(format!("{name}: the value {} is listed twice", w[0]));
        }
        let ends = (
            v.first().copied().unwrap_or(0.0),
            v.last().copied().unwrap_or(0.0),
        );
        if let Some(s) = start
            && !v.is_empty()
            && !(s >= ends.0 && s <= ends.1)
        {
            return Err(format!(
                "{name}: start {s} is outside the values from {} to {}",
                ends.0, ends.1
            ));
        }
        Param::new(name, Axis::List(v), ends, start)
    }

    /// One of `count` things without an order: the values are their numbers from 0 on.
    pub fn choice(name: &str, count: usize, start: usize) -> Result<Param, String> {
        let last = count.saturating_sub(1) as f64;
        Param::new(name, Axis::Choice(count), (0.0, last), Some(start as f64))
    }

    pub fn is_choice(&self) -> bool {
        matches!(self.axis, Axis::Choice(_))
    }

    fn new(name: &str, axis: Axis, ends: (f64, f64), start: Option<f64>) -> Result<Param, String> {
        let mut p = Param {
            name: name.to_string(),
            axis,
            ends,
            start: 0.5,
            start_moved: None,
        };
        match p.levels() {
            Some(0) => return Err(format!("{name}: no allowed value lies in the range")),
            Some(1) => {
                return Err(format!(
                    "{name}: only {} is allowed in the range: nothing to search, write the value \
                     into the deck",
                    p.value(0.0)
                ));
            }
            _ => {}
        }
        p.start = p.snap(p.start);
        if let Some(v) = start {
            p.start_at(v);
        }
        Ok(p)
    }

    /// Lets the search start at `v`, on a grid at the value nearest to it. `false`: `v` is
    /// outside the range and nothing changes.
    pub fn start_at(&mut self, v: f64) -> bool {
        // an end typed as "4.7n" may be read one bit off the same number in a deck
        let tol = 1e-12 * v.abs();
        if !(v >= self.ends.0 - tol && v <= self.ends.1 + tol) {
            return false;
        }
        self.start = self.snap(self.coordinate(v));
        let got = self.value(self.start);
        let moved = self.levels().is_some() && (got - v).abs() > 1e-12 * v.abs();
        self.start_moved = moved.then_some(got);
        true
    }

    /// The value the search starts at.
    pub fn start_value(&self) -> f64 {
        self.value(self.start)
    }

    /// Number of grid values; `None` = continuous.
    pub fn levels(&self) -> Option<usize> {
        match &self.axis {
            Axis::Continuous { .. } => None,
            Axis::Integer { levels, .. } => Some(*levels),
            Axis::List(v) => Some(v.len()),
            Axis::Choice(m) => Some(*m),
        }
    }

    /// The width of one grid step in the unit box, 0 for a continuous parameter.
    pub(super) fn grid_step(&self) -> f64 {
        self.levels().map_or(0.0, |m| 1.0 / (m - 1) as f64)
    }

    fn level(&self, x: f64, m: usize) -> usize {
        // x in [0, 1]: the floor lies in 0..m
        (x * (m - 1) as f64 + 0.5) as usize
    }

    /// The value at the unit coordinate `x` (0 to 1).
    pub fn value(&self, x: f64) -> f64 {
        match &self.axis {
            Axis::Continuous { lo, hi, log } => {
                let v = if x <= 0.0 {
                    *lo
                } else if x >= 1.0 {
                    *hi
                } else if *log {
                    let (a, b) = (fs_libm::log(*lo), fs_libm::log(*hi));
                    let v = fs_libm::exp(a + x * (b - a));
                    eight_digits(v, exponent(v))
                } else {
                    let big = if lo.abs() > hi.abs() { *lo } else { *hi };
                    eight_digits(lo + x * (hi - lo), exponent(big))
                };
                v.clamp(*lo, *hi) + 0.0
            }
            Axis::Integer { lo, levels } => lo + self.level(x, *levels) as f64 + 0.0,
            Axis::List(v) => v[self.level(x, v.len())],
            Axis::Choice(m) => self.level(x, *m) as f64,
        }
    }

    /// The unit coordinate of a value inside the range; on a grid that of the nearest one.
    fn coordinate(&self, v: f64) -> f64 {
        let x = match &self.axis {
            Axis::Continuous { lo, hi, log } if *log => {
                let (a, b) = (fs_libm::log(*lo), fs_libm::log(*hi));
                (fs_libm::log(v) - a) / (b - a)
            }
            Axis::Continuous { lo, hi, .. } => (v - lo) / (hi - lo),
            Axis::Integer { lo, levels } => (v - lo) / (levels - 1) as f64,
            Axis::Choice(m) => v / (m - 1) as f64,
            Axis::List(l) => {
                let mut best = 0;
                for (i, c) in l.iter().enumerate() {
                    if (c - v).abs() < (l[best] - v).abs() {
                        best = i;
                    }
                }
                best as f64 / (l.len() - 1) as f64
            }
        };
        clip(x)
    }

    /// `x` moved to the nearest grid point; unchanged for a continuous parameter.
    pub(super) fn snap(&self, x: f64) -> f64 {
        match self.levels() {
            Some(m) => self.level(x, m) as f64 / (m - 1) as f64,
            None => x,
        }
    }

    /// The cell a coordinate lies in: the grid point, or 1/2000 of a continuous range.
    pub(super) fn cell(&self, x: f64) -> usize {
        self.level(x, self.levels().unwrap_or(2001))
    }

    /// Whether the value at `x` is the lowest (-1) or highest (1) one allowed, else 0.
    pub fn at_edge(&self, x: f64) -> i32 {
        if self.is_choice() {
            return 0;
        }
        let v = self.value(x);
        i32::from(v == self.value(1.0)) - i32::from(v == self.value(0.0))
    }
}

/// All parameters of a search.
#[derive(Clone, Debug)]
pub struct Space(Vec<Param>);

impl Space {
    pub fn new(params: Vec<Param>) -> Result<Space, String> {
        if params.is_empty() {
            return Err("no parameter to search".into());
        }
        for (i, p) in params.iter().enumerate() {
            if params[..i]
                .iter()
                .any(|q| q.name.eq_ignore_ascii_case(&p.name))
            {
                return Err(format!("{}: parameter given twice", p.name));
            }
        }
        Ok(Space(params))
    }

    pub fn params(&self) -> &[Param] {
        &self.0
    }

    pub fn values(&self, x: &[f64]) -> Vec<f64> {
        self.0.iter().zip(x).map(|(p, x)| p.value(*x)).collect()
    }

    pub(super) fn start(&self) -> Vec<f64> {
        self.0.iter().map(|p| p.start).collect()
    }

    pub(super) fn snap(&self, x: &[f64]) -> Vec<f64> {
        self.0.iter().zip(x).map(|(p, x)| p.snap(*x)).collect()
    }

    /// Number of combinations; `None` with a continuous parameter or beyond `usize`.
    pub fn combinations(&self) -> Option<usize> {
        self.0
            .iter()
            .try_fold(1usize, |n, p| n.checked_mul(p.levels()?))
    }

    /// Every combination, those near the start point first (distance = sum over the
    /// parameters in the unit box), equal ones in the order of the parameters.
    pub(super) fn all(&self) -> Vec<Vec<f64>> {
        let start = self.start();
        let mut pts: Vec<(f64, Vec<f64>)> = vec![(0.0, vec![])];
        for (p, s) in self.0.iter().zip(start) {
            let m = p.levels().unwrap_or(1);
            pts = pts
                .into_iter()
                .flat_map(|(d, x)| {
                    (0..m).map(move |i| {
                        let c = i as f64 / (m - 1) as f64;
                        let mut y = x.clone();
                        y.push(c);
                        let far = if p.is_choice() {
                            f64::from(u8::from(c != s))
                        } else {
                            (c - s).abs()
                        };
                        (d + far, y)
                    })
                })
                .collect();
        }
        pts.sort_by(|a, b| a.0.total_cmp(&b.0));
        pts.into_iter().map(|p| p.1).collect()
    }

    /// Number of grid values of each parameter (continuous: 1).
    pub(super) fn grid(&self) -> Vec<usize> {
        self.0.iter().map(|p| p.levels().unwrap_or(1)).collect()
    }

    /// The point with these grid values, by number.
    pub(super) fn point(&self, levels: &[usize]) -> Vec<f64> {
        let at = |(p, l): (&Param, &usize)| *l as f64 * p.grid_step();
        self.0.iter().zip(levels).map(at).collect()
    }

    pub(super) fn values_at(&self, levels: &[usize]) -> Vec<f64> {
        self.values(&self.point(levels))
    }

    pub(super) fn levels_of(&self, x: &[f64]) -> Vec<usize> {
        let of = |((p, x), m): ((&Param, &f64), usize)| p.level(*x, m);
        self.0.iter().zip(x).zip(self.grid()).map(of).collect()
    }

    /// Every other grid value of every parameter, one at a time.
    pub(super) fn changes(&self, levels: &[usize]) -> Vec<Vec<usize>> {
        let mut out = vec![];
        for (i, m) in self.grid().into_iter().enumerate() {
            for k in (0..m).filter(|k| *k != levels[i]) {
                let mut y = levels.to_vec();
                y[i] = k;
                out.push(y);
            }
        }
        out
    }

    /// Designs of the final check at most.
    pub(super) fn steps(&self) -> usize {
        let of = |p: &Param| {
            if let Axis::Choice(m) = p.axis {
                m - 1
            } else {
                2
            }
        };
        self.0.iter().map(of).sum()
    }

    /// One step down and up in each parameter: a grid step, or 1 % of a continuous range (cut
    /// at the edge); of things without an order every other one. (parameter, up, point); steps
    /// that leave the range are missing.
    pub(super) fn neighbours(&self, x: &[f64]) -> Vec<(usize, bool, Vec<f64>)> {
        let mut out = vec![];
        for (i, p) in self.0.iter().enumerate() {
            if let Axis::Choice(m) = p.axis {
                let l = p.level(x[i], m);
                for k in (0..m).filter(|k| *k != l) {
                    let mut y = x.to_vec();
                    y[i] = k as f64 / (m - 1) as f64;
                    out.push((i, k > l, y));
                }
                continue;
            }
            for up in [false, true] {
                let mut y = x.to_vec();
                y[i] = match p.levels() {
                    Some(m) => {
                        let l = p.level(x[i], m);
                        if l == if up { m - 1 } else { 0 } {
                            continue;
                        }
                        (if up { l + 1 } else { l - 1 }) as f64 / (m - 1) as f64
                    }
                    None => clip(x[i] + if up { 0.01 } else { -0.01 }),
                };
                if p.value(y[i]) != p.value(x[i]) {
                    out.push((i, up, y));
                }
            }
        }
        out
    }
}

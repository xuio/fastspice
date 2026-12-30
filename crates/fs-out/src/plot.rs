//! In-memory analysis data for `.meas` and the writers: one [`Plot`] per analysis (and per
//! `.step` point), real or complex columns, LTspice probe names normalized to lower case.

use std::collections::HashMap;

use fs_ir::output::Waveforms;

/// Complex double with numpy's operation order (the semantics oracle `meas.py` runs on numpy).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct C64 {
    pub re: f64,
    pub im: f64,
}

// Inherent methods named like the std::ops traits on purpose: each one documents numpy's exact
// operation order, and they are passed around as plain `fn` values.
#[allow(clippy::should_implement_trait)]
impl C64 {
    pub const fn new(re: f64, im: f64) -> Self {
        C64 { re, im }
    }
    pub const fn real(re: f64) -> Self {
        C64 { re, im: 0.0 }
    }
    /// `|z|` = hypot (numpy `npy_cabs`).
    pub fn abs(self) -> f64 {
        fs_libm::hypot(self.re, self.im)
    }
    /// Argument in radians.
    pub fn arg(self) -> f64 {
        fs_libm::atan2(self.im, self.re)
    }
    pub fn add(self, b: C64) -> C64 {
        C64::new(self.re + b.re, self.im + b.im)
    }
    pub fn sub(self, b: C64) -> C64 {
        C64::new(self.re - b.re, self.im - b.im)
    }
    pub fn neg(self) -> C64 {
        C64::new(-self.re, -self.im)
    }
    /// `(ar*br - ai*bi) + (ar*bi + ai*br) i` (numpy and CPython).
    pub fn mul(self, b: C64) -> C64 {
        C64::new(
            self.re * b.re - self.im * b.im,
            self.re * b.im + self.im * b.re,
        )
    }
    /// numpy's complex division (Smith's method with a reciprocal scale).
    pub fn div(self, b: C64) -> C64 {
        let (ar, ai, br, bi) = (self.re, self.im, b.re, b.im);
        let (abr, abi) = (br.abs(), bi.abs());
        if abr >= abi {
            if abr == 0.0 && abi == 0.0 {
                C64::new(ar / abr, ai / abr)
            } else {
                let rat = bi / br;
                let scl = 1.0 / (br + bi * rat);
                C64::new((ar + ai * rat) * scl, (ai - ar * rat) * scl)
            }
        } else {
            let rat = br / bi;
            let scl = 1.0 / (bi + br * rat);
            C64::new((ar * rat + ai) * scl, (ai * rat - ar) * scl)
        }
    }
    /// CPython's `complex.__truediv__` (used where meas.py divides Python complex scalars).
    pub fn div_py(self, b: C64) -> Option<C64> {
        let (ar, ai, br, bi) = (self.re, self.im, b.re, b.im);
        let (abr, abi) = (br.abs(), bi.abs());
        if abr >= abi {
            if abr == 0.0 {
                return None; // ZeroDivisionError
            }
            let ratio = bi / br;
            let denom = br + bi * ratio;
            Some(C64::new(
                (ar + ai * ratio) / denom,
                (ai - ar * ratio) / denom,
            ))
        } else if abi >= abr {
            let ratio = br / bi;
            let denom = br * ratio + bi;
            Some(C64::new(
                (ar * ratio + ai) / denom,
                (ai * ratio - ar) / denom,
            ))
        } else {
            // NaNs
            Some(C64::new(f64::NAN, f64::NAN))
        }
    }
    /// Principal logarithm `log|z| + i arg z`.
    pub fn ln(self) -> C64 {
        C64::new(fs_libm::log(self.abs()), self.arg())
    }
    pub fn exp(self) -> C64 {
        let m = fs_libm::exp(self.re);
        if self.im == 0.0 {
            return C64::new(m, self.im);
        }
        C64::new(m * fs_libm::cos(self.im), m * fs_libm::sin(self.im))
    }
    /// Principal square root (C `csqrt` algorithm).
    pub fn sqrt(self) -> C64 {
        let (a, b) = (self.re, self.im);
        if a == 0.0 && b == 0.0 {
            return C64::new(0.0, b);
        }
        if b.is_infinite() {
            return C64::new(f64::INFINITY, b);
        }
        if a.is_nan() {
            return C64::new(a, f64::NAN);
        }
        if a.is_infinite() {
            // C17 G.6.4.2: b - b is 0 for finite b and NaN for NaN b
            let z = if b.is_nan() { b } else { 0.0 };
            return if a.is_sign_negative() {
                C64::new(z.abs(), a.abs().copysign(b))
            } else {
                C64::new(a, z.abs().copysign(b))
            };
        }
        let t = ((a.abs() + C64::new(a, b).abs()) * 0.5).sqrt();
        if a >= 0.0 {
            C64::new(t, b / (2.0 * t))
        } else {
            C64::new(b.abs() / (2.0 * t), if b < 0.0 { -t } else { t })
        }
    }
    /// numpy `nc_pow`: integer exponents |n| < 100 by repeated multiplication, else exp(b log a).
    pub fn pow(self, b: C64) -> C64 {
        let (ar, ai, br, bi) = (self.re, self.im, b.re, b.im);
        if br == 0.0 && bi == 0.0 {
            return C64::new(1.0, 0.0);
        }
        if ar == 0.0 && ai == 0.0 {
            return if br > 0.0 && bi == 0.0 {
                C64::new(0.0, 0.0)
            } else {
                C64::new(f64::NAN, f64::NAN)
            };
        }
        if bi == 0.0 && br.trunc() == br && br.abs() < 1e18 {
            let n = br as i64;
            if n == 1 {
                return self;
            } else if n == 2 {
                return self.mul(self);
            } else if n == 3 {
                return self.mul(self).mul(self);
            } else if n > -100 && n < 100 {
                let m = n.unsigned_abs();
                let mut aa = C64::new(1.0, 0.0);
                let mut p = self;
                let mut mask: u64 = 1;
                loop {
                    if m & mask != 0 {
                        aa = aa.mul(p);
                    }
                    mask <<= 1;
                    if m < mask {
                        break;
                    }
                    p = p.mul(p);
                }
                if br < 0.0 {
                    aa = C64::new(1.0, 0.0).div(aa);
                }
                return aa;
            }
        }
        b.mul(self.ln()).exp()
    }
}

/// Analysis kinds as `.meas` names them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AnalysisKind {
    #[default]
    Tran,
    Ac,
    Dc,
    Op,
    Noise,
    Tf,
    /// `.hb`: peak phasors over the frequency set.
    Hb,
}

impl AnalysisKind {
    pub fn keyword(self) -> &'static str {
        match self {
            AnalysisKind::Tran => "tran",
            AnalysisKind::Ac => "ac",
            AnalysisKind::Dc => "dc",
            AnalysisKind::Op => "op",
            AnalysisKind::Noise => "noise",
            AnalysisKind::Tf => "tf",
            AnalysisKind::Hb => "hb",
        }
    }
    pub fn from_keyword(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "tran" => AnalysisKind::Tran,
            "ac" => AnalysisKind::Ac,
            "dc" => AnalysisKind::Dc,
            "op" => AnalysisKind::Op,
            "noise" => AnalysisKind::Noise,
            "tf" => AnalysisKind::Tf,
            "hb" => AnalysisKind::Hb,
            _ => return None,
        })
    }
    /// From a raw file's `Plotname:`. Integrated noise is not a `.meas` plot.
    pub fn from_plotname(name: &str) -> Option<Self> {
        let n = name.to_lowercase();
        for (key, k) in [
            ("transient", Some(AnalysisKind::Tran)),
            ("ac analysis", Some(AnalysisKind::Ac)),
            // `.fra` raws (`<deck>.fra_<n>.raw`): complex columns over a frequency axis
            ("frequency response", Some(AnalysisKind::Ac)),
            ("dc transfer", Some(AnalysisKind::Dc)),
            ("dc sweep", Some(AnalysisKind::Dc)),
            ("operating point", Some(AnalysisKind::Op)),
            ("noise spectral", Some(AnalysisKind::Noise)),
            ("integrated noise", None),
            ("noise", Some(AnalysisKind::Noise)),
            ("transfer function", Some(AnalysisKind::Tf)),
            ("harmonic balance", Some(AnalysisKind::Hb)),
        ] {
            if n.contains(key) {
                return k;
            }
        }
        None
    }
    /// LTspice `Plotname:` text.
    pub fn plotname(self) -> &'static str {
        match self {
            AnalysisKind::Tran => "Transient Analysis",
            AnalysisKind::Ac => "AC Analysis",
            AnalysisKind::Dc => "DC transfer characteristic",
            AnalysisKind::Op => "Operating Point",
            AnalysisKind::Noise => "Noise Spectral Density - (V/Hz½ or A/Hz½)",
            AnalysisKind::Tf => "Transfer Function",
            AnalysisKind::Hb => "Harmonic Balance",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Column {
    Real(Vec<f64>),
    Complex(Vec<C64>),
}

impl Column {
    pub fn len(&self) -> usize {
        match self {
            Column::Real(v) => v.len(),
            Column::Complex(v) => v.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// One analysis' data. `names[k]` is the LTspice spelling (`V(out)`, `I(R1)`, `time`); lookups
/// use the lower-cased name.
#[derive(Clone, Debug)]
pub struct Plot {
    pub kind: AnalysisKind,
    /// Index of the axis column (time, frequency, swept source); `None` for an operating point.
    pub axis: Option<usize>,
    pub names: Vec<String>,
    pub cols: Vec<Column>,
    x: Vec<f64>,
    /// `x` is non-decreasing and NaN-free (`<[f64]>::is_sorted`), decided once here so the
    /// measurement lookups need not re-scan the axis; `x` is private and never changed later.
    x_sorted: bool,
    index: HashMap<String, usize>,
}

impl Plot {
    /// Build a plot. For `.tran` the axis is `|time|` (LTspice marks points by negating time).
    pub fn new(
        kind: AnalysisKind,
        axis: Option<usize>,
        names: Vec<String>,
        cols: Vec<Column>,
    ) -> Result<Plot, String> {
        if names.len() != cols.len() {
            return Err("plot: names and columns differ in count".into());
        }
        let n = cols.first().map_or(0, Column::len);
        if cols.iter().any(|c| c.len() != n) {
            return Err("plot: columns differ in length".into());
        }
        let x = match axis {
            None => vec![0.0; n.max(1)],
            Some(a) => match &cols[a] {
                Column::Real(v) if kind == AnalysisKind::Tran => {
                    v.iter().map(|t| t.abs()).collect()
                }
                Column::Real(v) => v.clone(),
                Column::Complex(v) => v.iter().map(|z| z.re).collect(),
            },
        };
        // (`is_sorted` alone calls a one-point NaN axis sorted)
        let x_sorted = x.is_sorted() && !x.iter().any(|v| v.is_nan());
        let mut index = HashMap::new();
        for (i, nm) in names.iter().enumerate() {
            index.entry(nm.to_lowercase()).or_insert(i);
        }
        Ok(Plot {
            kind,
            axis,
            names,
            cols,
            x,
            x_sorted,
            index,
        })
    }

    /// From the core's in-memory rows (real data). `time_offset` is subtracted from the scale
    /// (LTspice stores `time - tstart` and measures on that axis; see `raw` docs).
    pub fn from_waveforms(
        kind: AnalysisKind,
        axis_name: &str,
        w: &Waveforms,
        time_offset: f64,
    ) -> Result<Plot, String> {
        let mut names = Vec::with_capacity(w.columns.len() + 1);
        let mut cols = Vec::with_capacity(w.columns.len() + 1);
        let axis = if kind == AnalysisKind::Op {
            None
        } else {
            names.push(axis_name.to_string());
            let s = if time_offset != 0.0 {
                w.scale.iter().map(|t| t - time_offset).collect()
            } else {
                w.scale.clone()
            };
            cols.push(Column::Real(s));
            Some(0)
        };
        for (n, c) in w.columns.iter().zip(&w.data) {
            names.push(n.clone());
            cols.push(Column::Real(c.clone()));
        }
        Plot::new(kind, axis, names, cols)
    }

    /// The sweep axis (real part; zeros for an operating point).
    pub fn x(&self) -> &[f64] {
        &self.x
    }
    /// The axis is non-decreasing with no NaN, so `x().partition_point(|&v| v <= t)` is the
    /// number of points `<= t` and a forward cursor finds the same segment as a binary search.
    pub fn x_sorted(&self) -> bool {
        self.x_sorted
    }
    /// The axis runs downwards (`.dc V1 5 1 -1`): its first point lies above its last.
    pub fn descending(&self) -> bool {
        self.x.len() > 1 && self.x[0] > self.x[self.x.len() - 1]
    }
    /// The same plot with its points in reverse order.
    pub fn reversed(&self) -> Plot {
        let cols = self
            .cols
            .iter()
            .map(|c| match c {
                Column::Real(v) => Column::Real(v.iter().rev().copied().collect()),
                Column::Complex(v) => Column::Complex(v.iter().rev().copied().collect()),
            })
            .collect();
        Plot::new(self.kind, self.axis, self.names.clone(), cols)
            .expect("reversing keeps the shape")
    }
    pub fn npoints(&self) -> usize {
        self.cols.first().map_or(0, Column::len)
    }
    pub fn is_complex(&self) -> bool {
        self.cols.iter().any(|c| matches!(c, Column::Complex(_)))
    }
    /// Column by lower-case name.
    pub fn column(&self, lower: &str) -> Option<&Column> {
        self.index.get(lower).map(|&i| &self.cols[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_sorted_rule() {
        let mk = |kind, t: Vec<f64>| {
            Plot::new(kind, Some(0), vec!["time".into()], vec![Column::Real(t)])
                .unwrap()
                .x_sorted()
        };
        // .tran: |time| (LTspice's negated marks) is the axis; duplicates are fine
        assert!(mk(AnalysisKind::Tran, vec![0.0, -1e-9, 1e-9, 2e-9]));
        assert!(!mk(AnalysisKind::Tran, vec![0.0, 2e-9, 1e-9]));
        assert!(!mk(AnalysisKind::Tran, vec![f64::NAN]));
        assert!(!mk(AnalysisKind::Tran, vec![0.0, f64::NAN, 1.0]));
        assert!(mk(AnalysisKind::Tran, vec![]));
        // a descending .dc sweep is not sorted (its lookups keep the per-point search)
        assert!(!mk(AnalysisKind::Dc, vec![5.0, 4.0, 3.0]));
    }

    #[test]
    fn complex_ops() {
        let a = C64::new(1.0, 2.0);
        let b = C64::new(3.0, -4.0);
        assert_eq!(a.mul(b), C64::new(11.0, 2.0));
        let q = a.div(b);
        assert!((q.re - (-0.2)).abs() < 1e-16 && (q.im - 0.4).abs() < 1e-16);
        assert_eq!(a.pow(C64::real(2.0)), a.mul(a));
        let s = C64::new(-4.0, 0.0).sqrt();
        assert_eq!(s, C64::new(0.0, 2.0));
        assert_eq!(C64::new(3.0, 4.0).abs(), 5.0);
    }
}

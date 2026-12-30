//! Rational fit: one set of poles for `m` real-rational functions of frequency,
//! `F_e(s) = d_e + sum_k R_ke / (s - p_k)`, from samples at `s = j w`.
//!
//! Method: relaxed vector fitting with one QR per function, poles added where the error is largest
//! and taken out again while the error allows it, and the value at `w = 0` met by construction.
//! B. Gustavsen, A. Semlyen, "Rational approximation of frequency domain responses by vector
//! fitting", IEEE Trans. Power Delivery 14, 1999; B. Gustavsen, "Improving the pole relocating
//! properties of vector fitting", IEEE Trans. Power Delivery 21, 2006; D. Deschrijver, M. Mrozowski,
//! T. Dhaene, D. De Zutter, "Macromodeling of multiport systems using a fast implementation of the
//! vector fitting method", IEEE Microwave Wireless Comp. Lett. 18, 2008.
//!
//! Nothing here knows about S-parameters. A caller with its own idea of the poles (fixed or
//! log-spaced ones for smooth functions) uses [`relocate`] and [`solve`] directly.

use crate::C64;
use crate::linalg::{Mat, axpy, dot, each, eigenvalues, least_squares, products, qr};
use crate::passive::inverse_metric;
use crate::work;

/// Samples of `m` functions at `w`; `f` and `weight` are stored `[k * m + e]`.
#[derive(Clone, Copy, Debug)]
pub struct Samples<'a> {
    /// Angular frequencies, > 0, strictly rising.
    pub w: &'a [f64],
    pub f: &'a [C64],
    /// Weight of the error of each sample, > 0; the targets are for `weight * |error|`.
    pub weight: &'a [f64],
    /// The exact (real) values at `w = 0`, one per function.
    pub at_zero: Option<&'a [f64]>,
    /// Mean square of the weighted error that the noise of each sample alone gives; empty = none.
    /// [`Misfit`] is the error beyond it.
    pub floor: &'a [f64],
    /// Sums of functions with errors of their own.
    pub sums: &'a [Sum],
}

/// A sum of functions that is much smaller than they are, at some samples: its error is not seen in
/// theirs.
#[derive(Clone, Debug, PartialEq)]
pub struct Sum {
    /// `(function, factor)`.
    pub of: Vec<(usize, f64)>,
    /// In rising order of the samples.
    pub at: Vec<Row>,
}

/// The error `d` of a sum at one sample counts as `weight.0 Re(turn d)` and `weight.1 Im(turn d)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    pub k: usize,
    pub turn: C64,
    pub weight: (f64, f64),
    /// Mean square of the two together that the noise alone gives.
    pub noise: f64,
}

impl Row {
    pub(crate) fn parts(&self, re: f64, im: f64) -> (f64, f64) {
        let t = self.turn;
        (
            self.weight.0 * (t.re * re - t.im * im),
            self.weight.1 * (t.re * im + t.im * re),
        )
    }
}

impl Sum {
    /// The sum of a row of values.
    pub fn add(&self, x: &[C64]) -> C64 {
        let (mut re, mut im) = (0.0, 0.0);
        for (e, c) in &self.of {
            re += c * x[*e].re;
            im += c * x[*e].im;
        }
        C64::new(re, im)
    }
}

impl Samples<'_> {
    /// Number of functions.
    pub fn m(&self) -> usize {
        self.f.len().checked_div(self.w.len()).unwrap_or(0)
    }

    /// Most poles far below the band. The samples show the sum of their residues, the values at 0 the
    /// sum of `residue / pole`: with those values every port can have one (a capacitor in series).
    fn below(&self) -> usize {
        if self.at_zero.is_some() {
            (2 * self.m()).isqrt()
        } else {
            1
        }
    }
}

/// A rational model with common poles.
#[derive(Clone, Debug, PartialEq)]
pub struct Rational {
    /// Real poles (`im = 0`) and the upper one (`im > 0`) of each complex pair, rad/s, all with
    /// `re < 0`, in rising order of `(|p|, im p)`.
    pub poles: Vec<C64>,
    /// `coef[k * m + e]`, one row per state: `R` for a real pole; two rows `Re R`, `Im R` for a
    /// pair, which stands for `R / (s - p) + conj(R) / (s - conj(p))`.
    pub coef: Vec<f64>,
    /// The value at infinite frequency.
    pub d: Vec<f64>,
}

/// Number of states of a set of poles.
pub fn order(poles: &[C64]) -> usize {
    poles.iter().map(|p| if p.im == 0.0 { 1 } else { 2 }).sum()
}

/// The basis functions of `poles` at `s = j w`: `1/(s - p)`, and for a pair
/// `1/(s - p) + 1/(s - conj p)` and `j/(s - p) - j/(s - conj p)`.
pub fn basis(w: f64, poles: &[C64], out: &mut Vec<C64>) {
    out.clear();
    for p in poles {
        // 1 / (x + j y)
        let inv = |x: f64, y: f64| {
            let d = x * x + y * y;
            C64::new(x / d, -y / d)
        };
        let a = inv(-p.re, w - p.im);
        if p.im == 0.0 {
            out.push(a);
        } else {
            let b = inv(-p.re, w + p.im);
            out.push(C64::new(a.re + b.re, a.im + b.im));
            out.push(C64::new(b.im - a.im, a.re - b.re));
        }
    }
}

/// The basis functions at `w = 0`; they are real.
pub fn basis_at_zero(poles: &[C64]) -> Vec<f64> {
    let mut v = Vec::with_capacity(order(poles));
    for p in poles {
        let d = p.re * p.re + p.im * p.im;
        if p.im == 0.0 {
            v.push(-p.re / d);
        } else {
            v.push(2.0 * -p.re / d);
            v.push(-2.0 * p.im / d);
        }
    }
    v
}

impl Rational {
    /// Number of functions.
    pub fn m(&self) -> usize {
        self.d.len()
    }

    /// Number of states.
    pub fn order(&self) -> usize {
        order(&self.poles)
    }

    /// The model with `d` chosen so that the value at `w = 0` is `at_zero`.
    pub fn with_value_at_zero(poles: Vec<C64>, coef: Vec<f64>, at_zero: &[f64]) -> Rational {
        let mut d = at_zero.to_vec();
        for (z, row) in basis_at_zero(&poles).iter().zip(coef.chunks(d.len())) {
            axpy(-z, row, &mut d);
        }
        Rational { poles, coef, d }
    }

    /// All functions at `s = j w`, sums over the states in rising order.
    pub fn eval(&self, w: f64) -> Vec<C64> {
        let mut phi = Vec::new();
        basis(w, &self.poles, &mut phi);
        let mut v: Vec<C64> = self.d.iter().map(|d| C64::new(*d, 0.0)).collect();
        for (p, row) in phi.iter().zip(self.coef.chunks(self.m())) {
            for (v, x) in v.iter_mut().zip(row) {
                v.re += p.re * x;
                v.im += p.im * x;
            }
        }
        v
    }

    /// The values at `w = 0`.
    pub fn at_zero(&self) -> Vec<f64> {
        let mut v = self.d.clone();
        for (z, row) in basis_at_zero(&self.poles)
            .iter()
            .zip(self.coef.chunks(self.m()))
        {
            axpy(*z, row, &mut v);
        }
        v
    }

    /// The residues `[k * m + e]`, one row per entry of `poles`.
    pub fn residues(&self) -> Vec<C64> {
        let m = self.m();
        let mut r = Vec::with_capacity(self.poles.len() * m);
        let mut k = 0;
        for p in &self.poles {
            if p.im == 0.0 {
                r.extend(self.coef[k..k + m].iter().map(|x| C64::new(*x, 0.0)));
                k += m;
            } else {
                r.extend((0..m).map(|e| C64::new(self.coef[k + e], self.coef[k + m + e])));
                k += 2 * m;
            }
        }
        r
    }
}

/// The basis at all samples, column by column, real and imaginary parts apart.
struct Table {
    re: Mat,
    im: Mat,
}

impl Table {
    fn new(w: &[f64], poles: &[C64]) -> Table {
        let n = order(poles);
        let (mut re, mut im) = (Mat::zeros(w.len(), n), Mat::zeros(w.len(), n));
        let mut phi = Vec::with_capacity(n);
        for (k, w) in w.iter().enumerate() {
            basis(*w, poles, &mut phi);
            for (j, p) in phi.iter().enumerate() {
                re.col_mut(j)[k] = p.re;
                im.col_mut(j)[k] = p.im;
            }
        }
        Table { re, im }
    }

    /// Subtracts the values at `w = 0`.
    fn shift(&mut self, poles: &[C64]) {
        for (j, z) in basis_at_zero(poles).iter().enumerate() {
            for x in self.re.col_mut(j) {
                *x -= z;
            }
        }
    }
}

/// One function: its weights and the weighted samples, less the value at 0 if there is one.
struct Column {
    w: Vec<f64>,
    re: Vec<f64>,
    im: Vec<f64>,
}

impl Column {
    /// The sum `q` as a function at its samples, all weights 1.
    fn sum(s: &Samples, q: &Sum) -> Column {
        let m = s.m();
        let z = (s.at_zero).map_or(0.0, |z| q.of.iter().map(|(e, c)| c * z[*e]).sum());
        let mut c = Column {
            w: Vec::new(),
            re: Vec::new(),
            im: Vec::new(),
        };
        for r in &q.at {
            let f = q.add(&s.f[r.k * m..(r.k + 1) * m]);
            c.w.push(1.0);
            c.re.push(f.re - z);
            c.im.push(f.im);
        }
        c
    }

    fn new(s: &Samples, e: usize) -> Column {
        let m = s.m();
        let w: Vec<f64> = s.weight.iter().skip(e).step_by(m).copied().collect();
        let f = || s.f.iter().skip(e).step_by(m).zip(&w);
        let re = f().map(|(f, w)| w * f.re).collect();
        let im = f().map(|(f, w)| w * f.im).collect();
        Column { w, re, im }
    }
}

/// Poles from eigenvalues: mirrored into the left half plane, at least `1e-7 |p|` (pair) away from
/// the axis, one entry per pair, sorted.
fn canonical(ev: &[C64], w_top: f64) -> Vec<C64> {
    let mut p = Vec::with_capacity(ev.len());
    for e in ev {
        let a = fs_libm::hypot(e.re, e.im);
        let re = if e.re != 0.0 {
            -e.re.abs()
        } else {
            -1e-9 * if a > w_top { a } else { w_top }
        };
        if e.im.abs() <= 1e-12 * a {
            p.push(C64::new(re, 0.0));
        } else if e.im > 0.0 {
            p.push(C64::new(if re < -1e-7 * a { re } else { -1e-7 * a }, e.im));
        }
    }
    sort_poles(&mut p);
    p
}

fn sort_poles(p: &mut [C64]) {
    p.sort_by(|a, b| {
        let (x, y) = (fs_libm::hypot(a.re, a.im), fs_libm::hypot(b.re, b.im));
        x.total_cmp(&y)
            .then(a.im.total_cmp(&b.im))
            .then(a.re.total_cmp(&b.re))
    });
}

/// Pole relocation, up to `rounds` times; ends early when no pole moves by more than `1e-5` of its
/// size. Poles stay in the left half plane. If a round has no usable result (all samples zero, an
/// overflow) the poles before it are returned.
///
/// With [`Samples::at_zero`] the numerator is 0 at `w = 0` and stands for the samples less that
/// value. Without this a pole far below the band stays where it was: the samples only show its
/// residue `r`, which [`solve`] would then get wrong, because `S(0)` fixes `r / p`.
pub fn relocate(s: &Samples, poles: Vec<C64>, rounds: usize) -> Vec<C64> {
    let (kk, m) = (s.w.len(), s.m());
    let mut poles = poles;
    let mut size = 0.0;
    for (f, w) in s.f.iter().zip(s.weight) {
        size += w * w * (f.re * f.re + f.im * f.im);
    }
    let size = size.sqrt() / kk as f64;
    if !(size > 0.0 && size.is_finite()) {
        return poles;
    }
    for _ in 0..rounds {
        let n = order(&poles);
        // two real equations per sample must cover both halves of the unknowns
        if n == 0 || 2 * kk < 2 * n + 2 {
            break;
        }
        let t = Table::new(s.w, &poles);
        // the numerator: n states and a constant, or the states less their values at 0
        let mut left = None;
        if s.at_zero.is_some() {
            let mut t = Table::new(s.w, &poles);
            t.shift(&poles);
            left = Some(t);
        }
        let own = if left.is_some() { n } else { n + 1 };
        let many = m + s.sums.len();
        let mut all = Mat::zeros(many * (n + 1) + 1, n + 1);
        let flops = m as f64 * (4 * kk) as f64 * ((2 * n + 2) * (2 * n + 2)) as f64;
        let parts = each(many, flops, |e| {
            // a function that is 0 says nothing about the poles
            if e < m
                && s.f
                    .iter()
                    .skip(e)
                    .step_by(m)
                    .all(|f| f.re == 0.0 && f.im == 0.0)
                && s.at_zero.is_none()
            {
                return vec![0.0; (n + 1) * (n + 2) / 2];
            }
            let (c, at) = if e < m {
                let mut c = Column::new(s, e);
                if let Some(z) = s.at_zero {
                    axpy(-z[e], &c.w, &mut c.re);
                }
                (c, None)
            } else {
                let q = &s.sums[e - m];
                (Column::sum(s, q), Some(&q.at))
            };
            // the sample of row k
            let row = |k: usize| at.map_or(k, |at| at[k].k);
            let kk = c.w.len();
            let mut a = Mat::zeros(2 * kk, own + n + 1);
            let (lt, first) = left.as_ref().map_or((&t, 1), |t| (t, 0));
            for j in 0..own {
                let (re, im) = a.col_mut(j).split_at_mut(kk);
                if j < first {
                    re.copy_from_slice(&c.w);
                } else {
                    let (x, y) = (lt.re.col(j - first), lt.im.col(j - first));
                    for k in 0..kk {
                        re[k] = c.w[k] * x[row(k)];
                        im[k] = c.w[k] * y[row(k)];
                    }
                }
            }
            for j in 0..=n {
                let (re, im) = a.col_mut(own + j).split_at_mut(kk);
                // the constant comes first: where the data leaves the choice (more poles than it
                // needs), the later columns get 0, and a pole with c_k = 0 stays where it is
                if j > 0 {
                    let (x, y) = (t.re.col(j - 1), t.im.col(j - 1));
                    for k in 0..kk {
                        let (x, y) = (x[row(k)], y[row(k)]);
                        re[k] = -(c.re[k] * x - c.im[k] * y);
                        im[k] = -(c.re[k] * y + c.im[k] * x);
                    }
                } else {
                    for k in 0..kk {
                        re[k] = -c.re[k];
                        im[k] = -c.im[k];
                    }
                }
            }
            if let Some(at) = at {
                for col in a.a.chunks_exact_mut(2 * kk) {
                    let (re, im) = col.split_at_mut(kk);
                    for ((re, im), r) in re.iter_mut().zip(im).zip(at) {
                        (*re, *im) = r.parts(*re, *im);
                    }
                }
            }
            qr(&mut a, None);
            let mut r = Vec::with_capacity((n + 1) * (n + 2) / 2);
            for j in 0..=n {
                // a sum with few samples has fewer rows than that
                let get = |i: usize| {
                    if own + i < 2 * kk {
                        a.at(own + i, own + j)
                    } else {
                        0.0
                    }
                };
                r.extend((0..=j).map(get));
            }
            r
        });
        for (e, r) in parts.iter().enumerate() {
            let mut r = r.iter();
            for j in 0..=n {
                for (x, v) in all.col_mut(j)[e * (n + 1)..][..=j].iter_mut().zip(&mut r) {
                    *x = *v;
                }
            }
        }
        let last = many * (n + 1);
        for j in 0..n {
            let mut c = 0.0;
            for x in t.re.col(j) {
                c += x;
            }
            all.col_mut(j + 1)[last] = size * c;
        }
        all.col_mut(0)[last] = size * kk as f64;
        let mut rhs = vec![0.0; last + 1];
        rhs[last] = size * kk as f64;
        let x = least_squares(all, &rhs);
        // the scaling function is d + sum c_k phi_k; c / w_max has the unit of d
        let w_top = s.w[kk - 1];
        let (mut d, c) = (x[0], &x[1..]);
        let mut top = d.abs();
        for v in c {
            if v.abs() / w_top > top {
                top = v.abs() / w_top;
            }
        }
        if d.abs() < 1e-8 * top {
            d = if d >= 0.0 { 1e-8 } else { -1e-8 };
        }
        // zeros of the scaling function: eigenvalues of A - b c^T / d
        let mut a = vec![0.0; n * n];
        let mut b = Vec::with_capacity(n);
        for p in &poles {
            let k = b.len();
            a[k * n + k] = p.re;
            if p.im == 0.0 {
                b.push(1.0);
            } else {
                a[k * n + k + 1] = p.im;
                a[(k + 1) * n + k] = -p.im;
                a[(k + 1) * n + k + 1] = p.re;
                b.extend([2.0, 0.0]);
            }
        }
        for (i, bi) in b.iter().enumerate() {
            for j in 0..n {
                a[i * n + j] -= bi * c[j] / d;
            }
        }
        let Some(ev) = eigenvalues(n, &a) else { break };
        let q = canonical(&ev, s.w[kk - 1]);
        if order(&q) != n || q.iter().any(|p| !(p.re < 0.0 && (p.re + p.im).is_finite())) {
            break;
        }
        let same = q.len() == poles.len()
            && q.iter().zip(&poles).all(|(a, b)| {
                fs_libm::hypot(a.re - b.re, a.im - b.im) < 1e-5 * fs_libm::hypot(a.re, a.im)
            });
        poles = q;
        if same {
            break;
        }
    }
    poles
}

/// Three rules for poles the samples say little about, `w` = the samples.
/// (a) At most one pole above 10 x the band (it becomes real) and `below` poles below 1/10 of the
/// first sample: more of them only cancel each other. (b) A pole above the band is not sharper than its
/// distance to the band edge, `|re p| >= im p - w_max`. (c) A pole in the band is not sharper than `sharp`
/// times the distance of the two samples around it: they would not show it. The first real sample is
/// `first`, below it the distance is that to 0. With `sharp` below [`SHARP`] a pole may be as sharp as that
/// where the nearest sample shows at least half of its height ([`shown`]).
pub fn tidy(poles: &[C64], w: &[f64], below: usize, sharp: f64, first: usize) -> Vec<C64> {
    let (Some(lo), Some(hi)) = (w.first(), w.last()) else {
        return poles.to_vec();
    };
    let size = |p: &C64| fs_libm::hypot(p.re, p.im);
    let high = poles.iter().position(|p| size(p) > 10.0 * hi);
    // the highest ones stay
    let mut low = poles.iter().filter(|p| size(p) < 0.1 * lo).count();
    let mut out = Vec::with_capacity(poles.len());
    for (i, p) in poles.iter().enumerate() {
        let a = size(p);
        if a > 10.0 * hi {
            if Some(i) == high {
                out.push(C64::new(if p.im == 0.0 { p.re } else { -a }, 0.0));
            }
        } else if a < 0.1 * lo {
            if low <= below {
                out.push(*p);
            }
            low -= 1;
        } else {
            let d = p.im - hi;
            let k = w.partition_point(|x| *x < p.im);
            let least = if p.im == 0.0 {
                0.0
            } else if d > 0.0 {
                d
            } else if sharp > 0.0 {
                let step = if k > first { w[k] - w[k - 1] } else { w[first] };
                let (own, all) = (shown(w, k, p.im), SHARP * step);
                let own = if own < all { own } else { all };
                if own > sharp * step {
                    own
                } else {
                    sharp * step
                }
            } else {
                0.0
            };
            let blunt = p.re.abs() < least;
            out.push(C64::new(if blunt { -least } else { p.re }, p.im));
        }
    }
    sort_poles(&mut out);
    out
}

/// The least half width with which the sample next to a resonance at `im` shows half of its height, `k`: the
/// first sample from `im` on. At the distance `d` a resonance of the half width `a` has the share
/// `a / sqrt(a^2 + d^2)` of its height.
pub(crate) fn shown(w: &[f64], k: usize, im: f64) -> f64 {
    let up = w.get(k).map_or(f64::INFINITY, |x| x - im);
    let down = k.checked_sub(1).map_or(f64::INFINITY, |k| im - w[k]);
    let d = if up < down { up } else { down };
    // 1 / sqrt(3)
    0.577_350_269_189_625_8 * d
}

/// Number of points of the damping.
pub const OUTSIDE: usize = 30;

/// `n` values from `a` to `b`, equally spaced on a logarithmic axis.
pub(crate) fn log_grid(a: f64, b: f64, n: usize, out: &mut Vec<f64>) {
    let l = fs_libm::log(b / a);
    for i in 0..n {
        out.push(a * fs_libm::exp(l * i as f64 / (n - 1) as f64));
    }
}

/// The best coefficients for given poles, one weighted least-squares problem per function. With
/// `at_zero` the basis is `phi(s) - phi(0)`, so the value at 0 is exact and `d` follows from it.
///
/// `damping` > 0 adds [`OUTSIDE`] points from the end of the band to 1000 times that, with the wanted
/// value 0 and this weight: poles above the band can no longer have huge residues that cancel each
/// other inside it.
pub fn solve(s: &Samples, poles: Vec<C64>, damping: f64) -> Rational {
    let (kk, m) = (s.w.len(), s.m());
    let n = order(&poles);
    let mut w = s.w.to_vec();
    if damping > 0.0 {
        log_grid(s.w[kk - 1], 1e3 * s.w[kk - 1], OUTSIDE, &mut w);
    }
    let all = w.len();
    let mut t = Table::new(&w, &poles);
    if s.at_zero.is_some() {
        t.shift(&poles);
    }
    let cols = if s.at_zero.is_some() { n } else { n + 1 };
    let mut coef = vec![0.0; n * m];
    let mut d = vec![0.0; m];
    let flops = m as f64 * (4 * all) as f64 * (cols * cols) as f64;
    let parts = each(m, flops, |e| {
        let mut c = Column::new(s, e);
        // outside the band the wanted value is 0
        c.w.resize(all, damping);
        c.re.resize(all, 0.0);
        c.im.resize(all, 0.0);
        let mut a = Mat::zeros(2 * all, cols);
        for j in 0..cols {
            let (re, im) = a.col_mut(j).split_at_mut(all);
            if j < n {
                let (x, y) = (t.re.col(j), t.im.col(j));
                for k in 0..all {
                    re[k] = c.w[k] * x[k];
                    im[k] = c.w[k] * y[k];
                }
            } else {
                re.copy_from_slice(&c.w);
            }
        }
        let z = s.at_zero.map_or(0.0, |z| z[e]);
        let mut b = vec![0.0; 2 * all];
        for k in 0..all {
            b[k] = c.re[k] - c.w[k] * z;
            b[all + k] = c.im[k];
        }
        least_squares(a, &b)
    });
    let parts = with_sums(s, &t, cols, damping, parts, MANY_SUMS);
    for (e, x) in parts.iter().enumerate() {
        for j in 0..n {
            coef[j * m + e] = x[j];
        }
        if cols > n {
            d[e] = x[n];
        }
    }
    match s.at_zero {
        Some(z) => Rational::with_value_at_zero(poles, coef, z),
        None => Rational { poles, coef, d },
    }
}

/// What a sum asks for beyond `x`: `B sum_e f_e dx_e = d`; the rows of `B` as columns, and `d`. The triangle of
/// the QR factorization of `B` has the same squares with at most `cols` rows.
fn asked(s: &Samples, t: &Table, q: &Sum, cols: usize, x: &[Vec<f64>]) -> (Mat, Vec<f64>) {
    let n = t.re.cols;
    let c = Column::sum(s, q);
    let k = q.at.len();
    let mut b = Mat::zeros(2 * k, cols);
    for j in 0..cols {
        let col = b.col_mut(j);
        for (i, row) in q.at.iter().enumerate() {
            let (x, y) = if j < n {
                (t.re.col(j)[row.k], t.im.col(j)[row.k])
            } else {
                (1.0, 0.0)
            };
            (col[i], col[k + i]) = row.parts(x, y);
        }
    }
    let mut d = Mat::zeros(2 * k, 1);
    for (i, row) in q.at.iter().enumerate() {
        let (re, im) = row.parts(c.re[i], c.im[i]);
        (d.a[i], d.a[k + i]) = (re, im);
    }
    for (j, b) in b.a.chunks(if k > 0 { 2 * k } else { 1 }).enumerate() {
        let sum: f64 = q.of.iter().map(|(e, f)| f * x[*e][j]).sum();
        axpy(-sum, b, &mut d.a);
    }
    let whole = 2 * k <= cols;
    if !whole {
        qr(&mut b, Some(&mut d));
    }
    let rows = if whole { 2 * k } else { cols };
    d.a.truncate(rows);
    // the rows of the triangle as columns
    let mut phi = Mat::zeros(cols, rows);
    for j in 0..cols {
        for i in 0..if whole { rows } else { j + 1 } {
            phi.col_mut(i)[j] = b.at(i, j);
        }
    }
    (phi, d.a)
}

/// The coefficients `x` per function (each the least squares solution of its own samples) changed so
/// that the sums are met too: `min sum_e |R_e (x_e - y_e)|^2 + sum_q |sum's error|^2`, which is a
/// system with at most `cols` unknowns per sum. From `many` products on [`many_sums`] solves it.
fn with_sums(
    s: &Samples,
    t: &Table,
    cols: usize,
    damping: f64,
    x: Vec<Vec<f64>>,
    many: f64,
) -> Vec<Vec<f64>> {
    let mut x = x;
    if cols == 0 || s.sums.iter().all(|q| q.at.is_empty()) {
        return x;
    }
    let n = t.re.cols;
    let all = t.re.rows;
    let mut used: Vec<usize> = s
        .sums
        .iter()
        .flat_map(|q| q.of.iter().map(|o| o.0))
        .collect();
    used.sort_unstable();
    used.dedup();
    let flops = used.len() as f64 * (4 * all) as f64 * (cols * cols) as f64;
    // L with L L^T = (A^T A)^-1 of the function
    let inverse = each(used.len(), flops, |i| {
        let mut w = Column::new(s, used[i]).w;
        w.resize(all, damping);
        let mut a = Mat::zeros(2 * all + cols, cols);
        for j in 0..cols {
            let c = a.col_mut(j);
            for k in 0..all {
                if j < n {
                    c[k] = w[k] * t.re.col(j)[k];
                    c[all + k] = w[k] * t.im.col(j)[k];
                } else {
                    c[k] = w[k];
                }
            }
        }
        inverse_metric(a, 2 * all)
    });
    let Some(inverse) = inverse.into_iter().collect::<Option<Vec<Mat>>>() else {
        return x;
    };
    // sums of `2 k` rows, or of their triangle
    let height = |q: &Sum| {
        let k = 2 * q.at.len();
        if k <= cols { k } else { cols }
    };
    let rows: usize = s.sums.iter().map(height).sum();
    if (rows * rows * cols * used.len()) as f64 > many {
        return many_sums(s, t, cols, &used, &inverse, x);
    }
    let flops = |q: &Sum| (4 * q.at.len() * cols * cols + q.of.len() * cols * cols * cols) as f64;
    let flops: f64 = s.sums.iter().map(flops).sum();
    work::add(flops);
    // per sum: what is missing, and `f_e B L` of each of its functions, a column per row of `B`
    let parts = each(s.sums.len(), flops, |i| {
        let q = &s.sums[i];
        let (phi, d) = asked(s, t, q, cols, &x);
        let rows = phi.cols;
        let g: Vec<Mat> = (q.of.iter())
            .map(|(e, f)| {
                let l = &inverse[used.partition_point(|x| x < e)];
                let mut g = Mat::zeros(cols, rows);
                for r in 0..rows {
                    let phi = phi.col(r);
                    for (j, v) in g.col_mut(r).iter_mut().enumerate() {
                        *v = f * dot(&l.col(j)[..=j], &phi[..=j]);
                    }
                }
                g
            })
            .collect();
        (d, g)
    });
    let (miss, g): (Vec<Vec<f64>>, Vec<Vec<Mat>>) = parts.into_iter().unzip();
    let at: Vec<usize> = (miss.iter())
        .scan(0, |at, d| {
            *at += d.len();
            Some(*at - d.len())
        })
        .collect();
    // (I + G G^T) y = miss; most pairs of sums have few functions in common, with many ports all. The places
    // of every function in the sums:
    let places: Vec<Vec<(usize, usize)>> = (s.sums.iter())
        .map(|q| {
            let mut v: Vec<(usize, usize)> =
                (q.of.iter().enumerate()).map(|(i, o)| (o.0, i)).collect();
            v.sort_unstable();
            v
        })
        .collect();
    // two sums, and the places of their functions in common
    type Pair = (usize, usize, Vec<(usize, usize)>);
    let mut pairs: Vec<Pair> = Vec::new();
    for (p, a) in s.sums.iter().enumerate() {
        for (q, b) in places[..=p].iter().enumerate() {
            let mut common = Vec::new();
            for (i, (e, _)) in a.of.iter().enumerate() {
                let same = b[b.partition_point(|x| x.0 < *e)..].iter();
                common.extend(same.take_while(|x| x.0 == *e).map(|x| (i, x.1)));
            }
            if !common.is_empty() {
                pairs.push((p, q, common));
            }
        }
    }
    let size = |(p, q, c): &Pair| c.len() * miss[*p].len() * miss[*q].len();
    let flops = (2 * cols * pairs.iter().map(size).sum::<usize>()) as f64;
    work::add(flops);
    // only their sum is kept: one block per function would need far more memory than the file
    let blocks = each(pairs.len(), flops, |c| {
        let (p, q, common) = &pairs[c];
        fn columns(m: &Mat) -> Vec<&[f64]> {
            (0..m.cols).map(|c| m.col(c)).collect()
        }
        let mut sum = Mat::zeros(miss[*p].len(), miss[*q].len());
        for (i, j) in common {
            let block = products(&columns(&g[*q][*j]), &columns(&g[*p][*i]));
            axpy(1.0, &block, &mut sum.a);
        }
        sum
    });
    let mut h = Mat::zeros(rows, rows);
    for ((p, q, _), block) in pairs.iter().zip(&blocks) {
        for c in 0..block.cols {
            h.col_mut(at[*q] + c)[at[*p]..][..block.rows].copy_from_slice(block.col(c));
        }
    }
    for i in 0..rows {
        h.col_mut(i)[i] += 1.0;
    }
    let miss = miss.concat();
    let Some(y) = cholesky_solve(h, miss) else {
        return x;
    };
    let mut z = vec![vec![0.0; cols]; used.len()];
    for ((q, g), at) in s.sums.iter().zip(&g).zip(&at) {
        for ((e, _), g) in q.of.iter().zip(g) {
            let z = &mut z[used.partition_point(|x| x < e)];
            for (r, y) in y[*at..][..g.cols].iter().enumerate() {
                axpy(*y, g.col(r), z);
            }
        }
    }
    for ((l, e), z) in inverse.iter().zip(&used).zip(&z) {
        for (j, z) in z.iter().enumerate() {
            axpy(*z, &l.col(j)[..=j], &mut x[*e][..=j]);
        }
    }
    x
}

/// Products of the direct solution in [`with_sums`] from which on [`many_sums`] takes over: some twenty
/// solutions of this size are more work than any fit ever had before that.
const MANY_SUMS: f64 = 1e11;
/// The residual has fallen by this at the end.
const SUMS_CLOSE: f64 = 1e-11;
const SUMS_STEPS: usize = 1000;

/// [`with_sums`] for a file with many ports, where most of the sums take part of every function: the same
/// system `(I + G G^T) y = miss` by conjugate gradients, with the blocks of the single sums as the
/// preconditioner. A product with `G G^T = Phi^T F (A^T A)^-1 F^T Phi` needs no matrix of all rows: `Phi` =
/// the basis at the samples of each sum, `F` = the factors of the functions. The directions of most sums
/// are at right angles, so the sums meet little and some tens of steps are enough.
///
/// Source: preconditioned conjugate gradients, G. H. Golub, C. F. Van Loan, "Matrix Computations", 4th ed.
/// 2013, sec. 11.5.
fn many_sums(
    s: &Samples,
    t: &Table,
    cols: usize,
    used: &[usize],
    inverse: &[Mat],
    mut x: Vec<Vec<f64>>,
) -> Vec<Vec<f64>> {
    let ns = s.sums.len();
    let place = |e: usize| used.partition_point(|x| *x < e);
    // per sum: its functions, its rows, what is missing
    let of: Vec<Vec<(usize, f64)>> = (s.sums.iter())
        .map(|q| q.of.iter().map(|(e, f)| (place(*e), *f)).collect())
        .collect();
    let mut terms: Vec<Vec<(usize, f64)>> = vec![Vec::new(); used.len()];
    for (q, of) in of.iter().enumerate() {
        for (u, f) in of {
            terms[*u].push((q, *f));
        }
    }
    let entries: usize = of.iter().map(Vec::len).sum();
    let flops: usize = s.sums.iter().map(|q| 4 * q.at.len() * cols * cols).sum();
    work::add(flops as f64);
    let parts = each(ns, flops as f64, |q| asked(s, t, &s.sums[q], cols, &x));
    let (phi, miss): (Vec<Mat>, Vec<Vec<f64>>) = parts.into_iter().unzip();
    // L (L^T w)
    let through = |u: usize, w: &[f64]| -> Vec<f64> {
        let l = &inverse[u];
        let mut out = vec![0.0; cols];
        for j in 0..cols {
            let c = &l.col(j)[..=j];
            axpy(dot(c, &w[..=j]), c, &mut out[..=j]);
        }
        out
    };
    // (A^T A)^-1 F^T Phi y per function
    let spread = |y: &[Vec<f64>]| -> Vec<Vec<f64>> {
        let sums: Vec<Vec<f64>> = (phi.iter().zip(y))
            .map(|(phi, y)| {
                let mut v = vec![0.0; cols];
                for (r, y) in y.iter().enumerate() {
                    axpy(*y, phi.col(r), &mut v);
                }
                v
            })
            .collect();
        let flops = (2 * cols * (entries + 2 * used.len() * cols)) as f64;
        each(used.len(), flops, |u| {
            let mut w = vec![0.0; cols];
            for (q, f) in &terms[u] {
                axpy(*f, &sums[*q], &mut w);
            }
            through(u, &w)
        })
    };
    let step = (4 * cols * (entries + used.len() * cols)) as f64;
    let product = |y: &[Vec<f64>]| -> Vec<Vec<f64>> {
        work::add(step);
        let v = spread(y);
        each(ns, (2 * cols * entries) as f64, |q| {
            let mut w = vec![0.0; cols];
            for (u, f) in &of[q] {
                axpy(*f, &v[*u], &mut w);
            }
            let rows = y[q].iter().enumerate();
            rows.map(|(r, y)| y + dot(phi[q].col(r), &w)).collect()
        })
    };
    // the Cholesky factors of the blocks, row by row
    let flops = (4 * entries * cols * cols) as f64;
    work::add(flops);
    let blocks: Vec<Vec<Vec<f64>>> = each(ns, flops, |q| {
        let mut m = Mat::zeros(cols, cols);
        for (u, f) in &of[q] {
            for j in 0..cols {
                let c = &inverse[*u].col(j)[..=j];
                for (i, v) in c.iter().enumerate() {
                    axpy(f * f * v, c, &mut m.col_mut(i)[..=j]);
                }
            }
        }
        let phi = &phi[q];
        let rows: Vec<Vec<f64>> = (0..phi.cols)
            .map(|r| (0..cols).map(|i| dot(m.col(i), phi.col(r))).collect())
            .collect();
        let mut l: Vec<Vec<f64>> = Vec::with_capacity(phi.cols);
        for (i, row) in rows.iter().enumerate() {
            let mut c: Vec<f64> = (0..=i).map(|j| dot(row, phi.col(j))).collect();
            c[i] += 1.0;
            for j in 0..i {
                let v = c[j] - dot(&c[..j], &l[j][..j]);
                c[j] = v / l[j][j];
            }
            // at least 1 but for rounding
            c[i] = (c[i] - dot(&c[..i], &c[..i])).sqrt();
            l.push(c);
        }
        l
    });
    let precondition = |r: &[Vec<f64>]| -> Vec<Vec<f64>> {
        let solve = |(l, r): (&Vec<Vec<f64>>, &Vec<f64>)| {
            let mut z = r.clone();
            for i in 0..z.len() {
                z[i] = (z[i] - dot(&l[i][..i], &z[..i])) / l[i][i];
            }
            for i in (0..z.len()).rev() {
                z[i] /= l[i][i];
                let v = z[i];
                axpy(-v, &l[i][..i], &mut z[..i]);
            }
            z
        };
        blocks.iter().zip(r).map(solve).collect()
    };
    let scalar =
        |a: &[Vec<f64>], b: &[Vec<f64>]| -> f64 { a.iter().zip(b).map(|(a, b)| dot(a, b)).sum() };
    let mut y: Vec<Vec<f64>> = miss.iter().map(|m| vec![0.0; m.len()]).collect();
    let mut r = miss;
    let mut z = precondition(&r);
    let mut p = z.clone();
    let mut now = scalar(&r, &z);
    let end = SUMS_CLOSE * SUMS_CLOSE * now;
    for _ in 0..SUMS_STEPS {
        // written so that NaN ends it
        if !(now > end) || work::stopped() {
            break;
        }
        let q = product(&p);
        let a = now / scalar(&p, &q);
        if !a.is_finite() {
            break;
        }
        for ((y, r), (p, q)) in y.iter_mut().zip(&mut r).zip(p.iter().zip(&q)) {
            axpy(a, p, y);
            axpy(-a, q, r);
        }
        z = precondition(&r);
        let next = scalar(&r, &z);
        let b = next / now;
        for (p, z) in p.iter_mut().zip(&z) {
            for (p, z) in p.iter_mut().zip(z) {
                *p = z + b * *p;
            }
        }
        now = next;
    }
    for (e, v) in used.iter().zip(spread(&y)) {
        axpy(1.0, &v, &mut x[*e]);
    }
    x
}

/// Solves `H y = b` for a positive definite `H`, whose lower half is given. `None` if it is not.
pub(crate) fn cholesky_solve(mut h: Mat, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = h.cols;
    work::add((n * n * n) as f64 / 3.0);
    for j in 0..n {
        let d = h.at(j, j);
        if !(d > 0.0 && d.is_finite()) {
            return None;
        }
        let d = d.sqrt();
        for v in &mut h.col_mut(j)[j..] {
            *v /= d;
        }
        let (left, right) = h.a.split_at_mut((j + 1) * n);
        let c = &left[j * n..];
        for (i, col) in right.chunks_mut(n).enumerate() {
            let i = j + 1 + i;
            axpy(-c[i], &c[i..], &mut col[i..]);
        }
    }
    for j in 0..n {
        b[j] /= h.at(j, j);
        let (y, rest) = b.split_at_mut(j + 1);
        axpy(-y[j], &h.col(j)[j + 1..], rest);
    }
    for j in (0..n).rev() {
        let (y, rest) = b.split_at_mut(j + 1);
        y[j] = (y[j] - dot(&h.col(j)[j + 1..], rest)) / h.at(j, j);
    }
    Some(b)
}

/// Size of the weighted error of a model.
#[derive(Clone, Debug)]
pub struct Misfit {
    /// Root mean square over all samples and functions.
    pub rms: f64,
    /// The largest root mean square over the samples of one function.
    pub worst_function: f64,
    /// `rms` and `worst_function` of the functions alone, without the sums.
    pub alone: (f64, f64),
    /// The largest single value.
    pub worst: f64,
    /// Root mean square over the functions, per sample.
    pub per_sample: Vec<f64>,
}

/// A single error counts beyond this many standard deviations of the noise.
const DEVIATIONS: f64 = 3.0;

/// The weighted error of `r` at the samples, beyond that of the noise if [`Samples::floor`] is given.
pub fn misfit(s: &Samples, r: &Rational) -> Misfit {
    let (kk, m) = (s.w.len(), s.m());
    let mut per_sample = Vec::with_capacity(kk);
    let mut per_function = vec![0.0; m];
    let (mut sum, mut worst) = (0.0, 0.0);
    for k in 0..kk {
        let v = r.eval(s.w[k]);
        let mut row = 0.0;
        for e in 0..m {
            let (f, w) = (s.f[k * m + e], s.weight[k * m + e]);
            let (x, y) = (v[e].re - f.re, v[e].im - f.im);
            let mut q = (x * x + y * y) * (w * w);
            let mut single = q;
            if !s.floor.is_empty() {
                let n = s.floor[k * m + e];
                q -= n;
                single -= DEVIATIONS * DEVIATIONS * n;
            }
            row += q;
            per_function[e] += q;
            if single > worst || single.is_nan() {
                worst = single;
            }
        }
        sum += row;
        let row = if row < 0.0 { 0.0 } else { row };
        per_sample.push((row / m as f64).sqrt());
    }
    let root = |x: f64, n: usize| (if x < 0.0 { 0.0 } else { x } / n as f64).sqrt();
    let largest = |x: &[f64]| {
        let mut top = 0.0;
        for v in x {
            if *v > top || v.is_nan() {
                top = *v;
            }
        }
        root(top, kk)
    };
    let alone = (root(sum, kk * m), largest(&per_function));
    // a sum counts as one more function; its largest single value is no reason for more poles
    for q in s.sums {
        let mut own = 0.0;
        for row in &q.at {
            let k = row.k;
            let d = q.add(&r.eval(s.w[k]));
            let f = q.add(&s.f[k * m..(k + 1) * m]);
            let (x, y) = (d.re - f.re, d.im - f.im);
            let (x, y) = row.parts(x, y);
            let v = x * x + y * y - row.noise;
            own += v;
            let old = per_sample[k];
            let v = if v < 0.0 { 0.0 } else { v };
            per_sample[k] = (old * old + v / m as f64).sqrt();
        }
        let own = own * kk as f64 / q.at.len() as f64;
        sum += own;
        per_function.push(own);
    }
    Misfit {
        rms: root(sum, kk * (m + s.sums.len())),
        worst_function: largest(&per_function),
        alone,
        worst: worst.sqrt(),
        per_sample,
    }
}

/// What the search may use.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    /// Wanted root mean square of the weighted error.
    pub target: f64,
    /// Upper limit of the order; the search never goes above half the number of samples.
    pub max_order: usize,
    /// Number of pole pairs to start with; `None`: from the rotation of the phases.
    pub start_pairs: Option<usize>,
    /// See [`solve`]; 0 = none.
    pub damping: f64,
    /// See [`tidy`], rule (c); 0 = off.
    pub sharp: f64,
    /// Samples at the start that are none of the data, for the same rule.
    pub first: usize,
    /// A search that stagnates is not repeated when no function has an error above this, and no single
    /// value one above five times this; 0 = always.
    pub enough: f64,
}

impl Options {
    /// Good enough if a search gets no better.
    fn good(&self, e: &Misfit) -> bool {
        e.alone.1 <= self.enough && e.worst <= 5.0 * self.enough
    }
}

impl Default for Options {
    fn default() -> Options {
        Options {
            target: 1e-3,
            max_order: 400,
            start_pairs: None,
            damping: 0.0,
            sharp: 0.0,
            first: 0,
            enough: 0.0,
        }
    }
}

/// Why the search for the order ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// The target is met.
    Target,
    /// More poles did not help any more.
    Stagnation,
    /// The largest order was reached.
    OrderLimit,
    /// The limit of the work was reached ([`crate::work`]).
    Work,
}

/// A fit and how it was found.
#[derive(Clone, Debug)]
pub struct Fit {
    pub model: Rational,
    pub misfit: Misfit,
    pub end: End,
    /// Searches that were run (each with more poles at the start).
    pub starts: usize,
    /// Work of all searches: samples x functions x the square of the order, over all relocations.
    pub work: f64,
}

/// Smallest number of samples for a fit.
pub const MIN_SAMPLES: usize = 4;

/// A phase counts where the size is above this many deviations of the noise ...
const CLEAR: f64 = 8.0;
/// ... and when it has moved by this much (rad): to and fro by less is noise or a small ripple.
const MOVED: f64 = 1.0;
/// The part of the largest value that a function has to reach to count.
const LARGE: f64 = 0.03;

/// Total rotation of the phase in turns, the largest over all functions whose size reaches [`LARGE`] of
/// the largest one. Only samples above the noise count: in the stop band of a filter the phase of the
/// noise turns at every sample.
pub fn turns(s: &Samples) -> f64 {
    let m = s.m();
    let mut size = vec![0.0; m];
    let mut top = 0.0;
    for row in s.f.chunks(if m > 0 { m } else { 1 }) {
        for (size, f) in size.iter_mut().zip(row) {
            let a = fs_libm::hypot(f.re, f.im);
            if a > *size {
                *size = a;
            }
            if a > top {
                top = a;
            }
        }
    }
    // with a quarter turn from point to point the noise cannot be told: what is large counts always
    let noise = CLEAR * noise_level(s.w, s.f);
    let clear = if noise < LARGE * top {
        noise
    } else {
        LARGE * top
    };
    // the last sample that counts, the phase there and where it was counted last, the sum
    let mut last = vec![(None::<C64>, 0.0, 0.0); m];
    let mut rot = vec![0.0; m];
    for row in s.f.chunks(if m > 0 { m } else { 1 }) {
        for (e, f) in row.iter().enumerate() {
            if !(fs_libm::hypot(f.re, f.im) > clear) {
                continue;
            }
            let (g, phase, counted) = &mut last[e];
            if let Some(g) = g {
                let (re, im) = (f.re * g.re + f.im * g.im, f.im * g.re - f.re * g.im);
                *phase += fs_libm::atan2(im, re);
            }
            *g = Some(*f);
            let by = (*phase - *counted).abs();
            if by > MOVED {
                rot[e] += by;
                *counted = *phase;
            }
        }
    }
    let mut t = 0.0;
    for ((r, a), (_, phase, counted)) in rot.iter().zip(&size).zip(&last) {
        let r = r + (phase - counted).abs();
        if *a > LARGE * top && r > t {
            t = r;
        }
    }
    t / std::f64::consts::TAU
}

/// `n` start pairs over the band (real part = 1 % of the imaginary part), linear, or half linear
/// and half logarithmic for a band of more than a factor 30, at most one between two samples, and a real
/// pole at each end.
pub fn start_poles(w: &[f64], n: usize) -> Vec<C64> {
    let (Some(&lo), Some(&hi)) = (w.first(), w.last()) else {
        return Vec::new();
    };
    let mut x = Vec::with_capacity(n + 2);
    let mut linear = |a: f64, n: usize| {
        for i in 0..n {
            // the last one is exactly the end of the band
            x.push(if i + 1 == n && n > 1 {
                hi
            } else {
                a + (hi - a) * i as f64 / if n > 1 { n - 1 } else { 1 } as f64
            });
        }
    };
    if hi / lo > 30.0 {
        linear(hi / n as f64, n.div_ceil(2));
        let l = fs_libm::log(hi / lo);
        let steps = (n / 2) as f64;
        for i in 0..n / 2 {
            x.push(lo * fs_libm::exp(l * i as f64 / steps));
        }
    } else {
        linear(lo, n);
    }
    x.sort_by(f64::total_cmp);
    x.dedup();
    // two pairs without a sample between them are the same to the data: many of them where there are few
    // samples make the equations singular
    let mut before = None;
    x.retain(|x| {
        let k = w.partition_point(|w| w <= x);
        let first = before != Some(k);
        before = Some(k);
        first
    });
    let mut p = vec![C64::new(-lo, 0.0), C64::new(-hi, 0.0)];
    p.extend(x.iter().map(|x| C64::new(-0.01 * x, *x)));
    p
}

/// Finds poles, their number and the coefficients. `None` with fewer than [`MIN_SAMPLES`] samples
/// or if they break the rules of [`Samples`] (finite, frequencies > 0 and rising, weights > 0).
///
/// When a search stagnates above the target it is repeated with twice as many poles at the start,
/// at most three times.
pub fn fit(s: &Samples, opt: &Options) -> Option<Fit> {
    fit_within(s, opt, &mut |_, _| ())
}

/// Work of one relocation (or solve) of order `n`, as [`crate::linalg`] counts it.
fn one(s: &Samples, n: usize) -> f64 {
    let (k, m, n) = (s.w.len() as f64, s.m() as f64, (n + 1) as f64);
    m * n * n * (16.0 * k + 2.0 * n) + 25.0 * n * n * n
}

/// [`fit`] within the limit of the work of the caller, if it has one: then the best model so far
/// ([`End::Work`]), or `None` if not even the first one fits in. `begin` is called before every group
/// of relocations with the work the whole fit takes at least and at most, as far as known then.
pub fn fit_within(s: &Samples, opt: &Options, begin: &mut dyn FnMut(f64, f64)) -> Option<Fit> {
    fit_from(s, opt, &[], begin)
}

/// [`fit_within`] that goes on from the poles `from` of an earlier fit with one search; with none it
/// starts as [`fit`] does.
pub fn fit_from(
    s: &Samples,
    opt: &Options,
    from: &[C64],
    begin: &mut dyn FnMut(f64, f64),
) -> Option<Fit> {
    let (kk, m) = (s.w.len(), s.m());
    let bad = |x: &f64| !x.is_finite();
    if kk < MIN_SAMPLES
        || m == 0
        || s.f.iter().any(|x| bad(&x.re) || bad(&x.im))
        || s.w.iter().chain(s.weight).any(bad)
        || s.at_zero.is_some_and(|z| z.iter().any(bad))
        || s.w[0] <= 0.0
        || s.w.windows(2).any(|p| p[0] >= p[1])
        || s.weight.iter().any(|x| *x <= 0.0)
    {
        return None;
    }
    // a coarse sweep of a part whose phase turns fast needs more than one pole for two samples
    let around = turns(s);
    let need = (TURN * around) as usize + REST;
    let need = if need < kk { need } else { kk };
    let least = |a: usize, b: usize| if a < b { a } else { b };
    let half = least(opt.max_order, kk / 2);
    let most = least(opt.max_order, if need > kk / 2 { need } else { kk / 2 });
    let (half, most) = (
        if half < 2 { 2 } else { half },
        if most < 2 { 2 } else { most },
    );
    let mut pairs = opt.start_pairs.unwrap_or_else(|| {
        let t = around as usize + 2;
        let t = if t > kk / 8 { kk / 8 } else { t };
        if t < 4 { 4 } else { t }
    });
    let mut best: Option<Fit> = None;
    let (mut starts, mut work) = (0, 0.0);
    loop {
        if pairs > (half - 2) / 2 {
            pairs = (half - 2) / 2;
        }
        let start = if from.is_empty() {
            start_poles(s.w, pairs)
        } else {
            from.to_vec()
        };
        let Some(f) = search(s, opt, most, start, !from.is_empty(), begin) else {
            break;
        };
        starts += 1;
        let than = best.as_ref().map(|b| f.misfit.rms / b.misfit.rms);
        work += f.work;
        let mut again = f.end == End::Stagnation && !opt.good(&f.misfit);
        // more poles at the start change nothing: the data has something no poles describe
        if work > CHEAP && than.is_some_and(|x| !(x < PROGRESS)) {
            again = false;
        }
        let better = |b: &Fit, x: f64| x < 0.5 || x < PROGRESS && !opt.good(&b.misfit);
        if best.as_ref().is_none_or(|b| better(b, than.unwrap_or(0.0))) {
            best = Some(f);
        }
        pairs = if pairs < 6 { 12 } else { 2 * pairs };
        if !again || !from.is_empty() || starts == 4 || 2 * pairs > kk / 2 || work::over() {
            break;
        }
    }
    best.map(|b| Fit { starts, work, ..b })
}

/// Poles that one turn of the phase takes (a delay `T` has a pair every `1 / 2T`, a turn every `1 / T`),
/// and those for everything else.
const TURN: f64 = 4.0;
const REST: usize = 16;

/// No resonance of a second fit, of a fit of data with gain, or of one with more than one pole for two
/// samples is sharper than this times the distance of the two samples around it ([`tidy`]): more poles
/// must not add what no sample shows.
pub(crate) const SHARP: f64 = 0.5;
/// The same for a resonance that a sample shows ([`shown`]), where the limit above leaves no model.
pub(crate) const SHARPER: f64 = 0.05;

/// Rounds of relocation that are added, up to twice, when the error went up.
const SETTLE: usize = 5;

/// Up to this [`Fit::work`] (about 0.1 s) a search is repeated also when that did not help before.
const CHEAP: f64 = 5e7;

/// What twice the order, or a search with more poles at the start, has to make of the error.
pub(crate) const PROGRESS: f64 = 0.7;

/// Limits of the weighted error in units of `1.15 target`: one function, one sample.
const FUNCTION_LIMIT: f64 = 2.0;
/// The error of one function at the target, in units of it.
pub const MET: f64 = 1.15 * FUNCTION_LIMIT;
const SAMPLE_LIMIT: f64 = 6.0;

fn search(
    s: &Samples,
    opt: &Options,
    most: usize,
    mut poles: Vec<C64>,
    again: bool,
    begin: &mut dyn FnMut(f64, f64),
) -> Option<Fit> {
    let kk = s.w.len();
    let lim = 1.15 * opt.target;
    // more poles than one for two samples can hide a resonance between them
    let sharp = |n: usize| {
        if n <= kk / 2 || opt.sharp > SHARP {
            opt.sharp
        } else {
            SHARP
        }
    };
    let mut best: Option<(Rational, Misfit)> = None;
    let mut log: Vec<(usize, f64)> = Vec::new();
    let (mut stall, mut work) = (0, 0.0);
    let mut rounds = 5;
    let end = loop {
        // at least this group and taking poles out again; at most all orders up to the largest one
        let next = one(s, order(&poles));
        let used = work::used();
        begin(used + 12.0 * next, used + 25.0 * one(s, most));
        if best.as_ref().is_some_and(|b| opt.good(&b.1)) {
            work::usable();
        }
        if !work::room(rounds as f64 * next) {
            best.as_ref()?;
            break End::Work;
        }
        let count = order(&poles);
        poles = tidy(
            &relocate(s, poles, rounds),
            s.w,
            s.below(),
            sharp(count),
            opt.first,
        );
        let mut r = solve(s, poles.clone(), opt.damping);
        let mut e = misfit(s, &r);
        // more poles and a much larger error: they have not settled yet
        let mut all = rounds;
        while all < rounds + 2 * SETTLE
            && !work::over()
            && best.as_ref().is_some_and(|b| e.rms > 1.5 * b.1.rms)
        {
            all += SETTLE;
            let p2 = tidy(
                &relocate(s, poles.clone(), SETTLE),
                s.w,
                s.below(),
                sharp(count),
                opt.first,
            );
            let r2 = solve(s, p2.clone(), opt.damping);
            let e2 = misfit(s, &r2);
            if !(e2.rms < e.rms) {
                break;
            }
            (poles, r, e) = (p2, r2, e2);
        }
        let n = order(&poles);
        work += (all * kk * s.m()) as f64 * ((n + 1) * (n + 1)) as f64;
        let rms = e.rms;
        log.push((n, rms));
        let met =
            rms <= lim && e.worst <= SAMPLE_LIMIT * lim && e.worst_function <= FUNCTION_LIMIT * lim;
        // the functions are met, only the sums are not
        let sums =
            e.alone.0 <= lim && e.worst <= SAMPLE_LIMIT * lim && e.alone.1 <= FUNCTION_LIMIT * lim;
        let per_sample = e.per_sample.clone();
        // progress in the functions alone counts too: the sums can be stuck in the noise
        let gains =
            |b: &Misfit| rms < 0.9 * b.rms || rms <= 1.02 * b.rms && e.alone.0 < 0.9 * b.alone.0;
        if met || best.as_ref().is_none_or(|b| gains(&b.1)) {
            best = Some((r, e));
            stall = 0;
        } else {
            stall += 1;
        }
        if met {
            break End::Target;
        }
        // twice the order has to help, or the poles only follow errors of the data
        let slow = (n >= 40 || sums && n >= 8) && {
            let mut m = f64::INFINITY;
            for (order, v) in &log {
                if 2 * order <= n && *v < m {
                    m = *v;
                }
            }
            rms > PROGRESS * m
        };
        if stall >= 4 || slow || !rms.is_finite() {
            break End::Stagnation;
        }
        // no room for one more pair
        if n + 2 > most {
            break End::OrderLimit;
        }
        // new pairs where the error is largest, not next to each other
        let mut by_error: Vec<usize> = (0..kk).collect();
        by_error.sort_by(|a, b| per_sample[*b].total_cmp(&per_sample[*a]).then(a.cmp(b)));
        let gap = kk / (4 * n + 8);
        let gap = if gap > 2 { gap } else { 2 };
        // few at a time near the end: what is too much has to be taken out again
        let part = if again { 20 } else { 10 };
        let count = if n >= 2 * part { n / part } else { 1 };
        let room = (most - n) / 2;
        let count = if count < room { count } else { room };
        let mut add: Vec<usize> = Vec::new();
        for i in by_error {
            if add.iter().all(|j| i.abs_diff(*j) > gap) {
                add.push(i);
                if add.len() == count {
                    break;
                }
            }
        }
        add.sort_unstable();
        poles.extend(add.iter().map(|i| C64::new(-0.01 * s.w[*i], s.w[*i])));
        rounds = 3;
    };
    let (mut r, mut e) = best.expect("the loop ran at least once");

    // take poles out while the error stays within the limits; it does not go up to them when a single
    // sample or function has missed the target: how far would be a matter of the start poles
    let lim = if end == End::Target {
        lim
    } else {
        1.02 * e.rms
    };
    let peak = if end != End::Target && 1.05 * e.worst > SAMPLE_LIMIT * lim {
        1.05 * e.worst
    } else {
        SAMPLE_LIMIT * lim
    };
    // two failures end it, a failed group not counted; when going on from an earlier fit the first one
    let (mut fails, mut group) = (0, false);
    for _ in 0..60 {
        if r.poles.is_empty()
            || fails == 2 + usize::from(group)
            || again && fails == 1
            || fails >= r.poles.len()
            || !e.rms.is_finite()
            || work::over()
        {
            break;
        }
        let c = effect(s, &r);
        // first all poles with little effect together, then one at a time
        let mut drop: Vec<bool> = c.iter().map(|c| *c < 0.3 * lim).collect();
        if fails > 0 || !drop.contains(&true) {
            let mut o: Vec<usize> = (0..c.len()).collect();
            o.sort_by(|a, b| c[*a].total_cmp(&c[*b]).then(a.cmp(b)));
            drop.fill(false);
            drop[o[if group { fails - 1 } else { fails }]] = true;
        } else {
            group = true;
        }
        let kept = r.poles.iter().zip(&drop).filter(|(_, d)| !**d);
        let q = tidy(
            &relocate(s, kept.map(|(p, _)| *p).collect(), 3),
            s.w,
            s.below(),
            sharp(r.order()),
            opt.first,
        );
        let r2 = solve(s, q, opt.damping);
        let e2 = misfit(s, &r2);
        let ok = e2.rms <= lim && e2.worst <= peak && 3.0 * e2.worst_function <= peak;
        if ok && r2.order() < r.order() {
            (r, e) = (r2, e2);
            (fails, group) = (0, false);
        } else {
            fails += 1;
        }
    }
    Some(Fit {
        model: r,
        misfit: e,
        end,
        starts: 1,
        work,
    })
}

/// The largest weighted change of any sample if a pole is left out, per pole.
fn effect(s: &Samples, r: &Rational) -> Vec<f64> {
    let m = s.m();
    let zero = basis_at_zero(&r.poles);
    let mut top = vec![0.0; r.poles.len()];
    let mut phi = Vec::new();
    for (k, w) in s.w.iter().enumerate() {
        basis(*w, &r.poles, &mut phi);
        if s.at_zero.is_some() {
            for (p, z) in phi.iter_mut().zip(&zero) {
                p.re -= z;
            }
        }
        let mut j = 0;
        for (p, top) in r.poles.iter().zip(&mut top) {
            let states = if p.im == 0.0 { 1 } else { 2 };
            for e in 0..m {
                let (mut re, mut im) = (0.0, 0.0);
                for (i, phi) in phi.iter().enumerate().skip(j).take(states) {
                    re += phi.re * r.coef[i * m + e];
                    im += phi.im * r.coef[i * m + e];
                }
                let w = s.weight[k * m + e];
                let q = (re * re + im * im) * (w * w);
                if q > *top {
                    *top = q;
                }
            }
            j += states;
        }
    }
    top.iter().map(|x| x.sqrt()).collect()
}

/// Smallest number of samples for [`noise_profile`].
pub const MIN_PROFILE: usize = 20;
/// Half width of the window of [`noise_profile`], in samples.
const WINDOW: usize = 12;
/// A cubic over twice the distance misses a function by at least this factor more, down to about five
/// samples per turn of its phase; noise by the same amount.
const COARSER: f64 = 7.0;

/// Noise of every value `f` (`f.len() / w.len()` functions, row by row), as the deviation of its real
/// and its imaginary part. Measured data has one that changes over the band by a factor of 100.
///
/// `d1` = distance of a sample from the cubic through its two neighbours on either side, `d2` = the
/// same with every second neighbour, both as in [`noise_level`] and as running medians over
/// `2 WINDOW + 1` samples. What the function itself does between the samples is in `d2` at least
/// [`COARSER`] times larger, so `(c^2 d1^2 - d2^2) / (c^2 - 1)` is the square of the noise, or 0.
/// Never above `most`: a resonance with a few samples looks the same. All 0 with fewer than
/// [`MIN_PROFILE`] samples.
pub fn noise_profile(w: &[f64], f: &[C64], most: f64) -> Vec<f64> {
    let kk = w.len();
    let m = f.len().checked_div(kk).unwrap_or(0);
    let mut out = vec![0.0; f.len()];
    if kk < MIN_PROFILE || m == 0 {
        return out;
    }
    // distances per function, for the samples 2 h .. kk - 2 h
    let distances = |h: usize| {
        let mut dist = Mat::zeros(kk - 4 * h, m);
        for i in 2 * h..kk - 2 * h {
            let nb = [i - 2 * h, i - h, i + h, i + 2 * h];
            let (l, g) = cubic(w, i, nb);
            for e in 0..m {
                dist.col_mut(e)[i - 2 * h] = off(f, m, e, i, nb, l) / g;
            }
        }
        dist
    };
    let (one, two) = (distances(1), distances(2));
    let mut buf = Vec::with_capacity(2 * WINDOW + 1);
    let mut around = |x: &[f64], first: usize, k: usize| {
        let i = k.saturating_sub(first);
        let i = if i < x.len() { i } else { x.len() - 1 };
        let a = i.saturating_sub(WINDOW);
        let b = if i + WINDOW < x.len() {
            i + WINDOW + 1
        } else {
            x.len()
        };
        buf.clear();
        buf.extend_from_slice(&x[a..b]);
        median(&mut buf)
    };
    for e in 0..m {
        for k in 0..kk {
            let a = around(one.col(e), 2, k);
            let b = around(two.col(e), 4, k);
            let v = (COARSER * COARSER * a * a - b * b) / (COARSER * COARSER - 1.0);
            if v > 0.0 {
                let v = v.sqrt() / 1.177;
                out[k * m + e] = if v < most { v } else { most };
            }
        }
    }
    out
}

/// Weights of the cubic through the samples `nb` at sample `i`, and the length of that weight vector
/// with the sample itself.
fn cubic(w: &[f64], i: usize, nb: [usize; 4]) -> ([f64; 4], f64) {
    let mut l = [1.0; 4];
    let mut g = 1.0;
    for a in 0..4 {
        for b in 0..4 {
            if a != b {
                l[a] *= (w[i] - w[nb[b]]) / (w[nb[a]] - w[nb[b]]);
            }
        }
        g += l[a] * l[a];
    }
    (l, g.sqrt())
}

/// Distance of sample `i` of function `e` from that cubic.
fn off(f: &[C64], m: usize, e: usize, i: usize, nb: [usize; 4], l: [f64; 4]) -> f64 {
    let mut r = f[i * m + e];
    for a in 0..4 {
        let x = f[nb[a] * m + e];
        r.re -= l[a] * x.re;
        r.im -= l[a] * x.im;
    }
    fs_libm::hypot(r.re, r.im)
}

/// Noise of data that is smooth between neighbouring samples: the distance of each sample from the
/// cubic through its two neighbours on either side, divided by the length of that weight vector;
/// the median over the samples, then over the functions, over 1.177 (the median of `|x + j y|` for
/// normal `x`, `y` of deviation 1). So it is the deviation of the real and of the imaginary part. 0
/// with fewer than 12 samples.
pub fn noise_level(w: &[f64], f: &[C64]) -> f64 {
    let kk = w.len();
    let m = f.len().checked_div(kk).unwrap_or(0);
    if kk < 12 || m == 0 {
        return 0.0;
    }
    let mut dist = Mat::zeros(kk - 4, m);
    for i in 2..kk - 2 {
        let nb = [i - 2, i - 1, i + 1, i + 2];
        let (l, g) = cubic(w, i, nb);
        for e in 0..m {
            dist.col_mut(e)[i - 2] = off(f, m, e, i, nb, l) / g;
        }
    }
    let mut per: Vec<f64> = (0..m).map(|e| median(dist.col_mut(e))).collect();
    median(&mut per) / 1.177
}

/// The middle value; the mean of the two middle ones for an even number.
pub(crate) fn median(x: &mut [f64]) -> f64 {
    x.sort_by(f64::total_cmp);
    let h = x.len() / 2;
    if x.len() % 2 == 1 {
        x[h]
    } else {
        0.5 * (x[h - 1] + x[h])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linalg::tests::Rnd;

    /// Conjugate gradients and the direct solution give the same coefficients.
    #[test]
    fn many_sums_solves_the_same_system() {
        let mut rnd = Rnd(5);
        let (kk, m) = (40, 10);
        let w: Vec<f64> = (1..=kk).map(|k| k as f64).collect();
        let mut value = || C64::new(rnd.u(), rnd.u());
        let f: Vec<C64> = (0..kk * m).map(|_| value()).collect();
        let weight: Vec<f64> = (0..kk * m).map(|_| 1.0 + value().re.abs()).collect();
        // most of them with all functions, some with three, far heavier than the functions
        let sums: Vec<Sum> = (0..7)
            .map(|q| Sum {
                of: (0..if q < 2 { 3 } else { m })
                    .map(|e| (e, value().re))
                    .collect(),
                at: (0..8)
                    .map(|k| Row {
                        k: k + q,
                        turn: value(),
                        weight: (300.0, 30.0),
                        noise: 0.0,
                    })
                    .collect(),
            })
            .collect();
        let s = Samples {
            w: &w,
            f: &f,
            weight: &weight,
            at_zero: None,
            floor: &[],
            sums: &sums,
        };
        let poles = vec![
            C64::new(-3.0, 0.0),
            C64::new(-1.0, 9.0),
            C64::new(-2.0, 25.0),
        ];
        let t = Table::new(&w, &poles);
        let cols = order(&poles) + 1;
        let x: Vec<Vec<f64>> = (0..m)
            .map(|_| (0..cols).map(|_| value().re).collect())
            .collect();
        let direct = with_sums(&s, &t, cols, 0.0, x.clone(), f64::INFINITY);
        let steps = with_sums(&s, &t, cols, 0.0, x.clone(), 0.0);
        let mut moved = 0.0;
        for (e, (a, b)) in direct.iter().zip(&steps).enumerate() {
            for (j, (a, b)) in a.iter().zip(b).enumerate() {
                moved += (a - x[e][j]).abs();
                assert!((a - b).abs() < 1e-8, "{e} {j}: {a} {b}");
            }
        }
        assert!(moved > 0.1, "{moved}");
    }
}

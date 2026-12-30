//! Expression values for `.meas`: real or complex, scalar or one value per saved point, with
//! numpy's broadcasting and dtype rules (meas.py evaluates on numpy arrays). An array is complex
//! as a whole, as a numpy array is.

use crate::plot::C64;

#[derive(Clone, Debug, PartialEq)]
pub enum V {
    R(f64),
    C(C64),
    RA(Vec<f64>),
    CA(Vec<C64>),
}

pub type VResult = Result<V, String>;

/// numpy `maximum`: NaN-propagating, first operand on ties.
pub fn np_max(a: f64, b: f64) -> f64 {
    if a >= b || a.is_nan() { a } else { b }
}
/// numpy `minimum`.
pub fn np_min(a: f64, b: f64) -> f64 {
    if a <= b || a.is_nan() { a } else { b }
}
/// numpy `sign`.
pub fn np_sign(x: f64) -> f64 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else if x == 0.0 {
        0.0
    } else {
        x
    }
}
pub fn truth(b: bool) -> f64 {
    if b { 1.0 } else { 0.0 }
}

#[allow(clippy::len_without_is_empty)] // `len` is None for scalars, not a container size
impl V {
    pub fn len(&self) -> Option<usize> {
        match self {
            V::R(_) | V::C(_) => None,
            V::RA(v) => Some(v.len()),
            V::CA(v) => Some(v.len()),
        }
    }
    pub fn is_complex(&self) -> bool {
        matches!(self, V::C(_) | V::CA(_))
    }
    pub fn is_scalar(&self) -> bool {
        matches!(self, V::R(_) | V::C(_))
    }
    /// Element i (broadcast), complex view.
    pub fn c_at(&self, i: usize) -> C64 {
        match self {
            V::R(x) => C64::real(*x),
            V::C(z) => *z,
            V::RA(v) => C64::real(v[i]),
            V::CA(v) => v[i],
        }
    }
    /// Element i (broadcast), real part.
    pub fn re_at(&self, i: usize) -> f64 {
        match self {
            V::R(x) => *x,
            V::C(z) => z.re,
            V::RA(v) => v[i],
            V::CA(v) => v[i].re,
        }
    }
    /// Real part (numpy `np.real`).
    pub fn real(&self) -> V {
        match self {
            V::R(_) | V::RA(_) => self.clone(),
            V::C(z) => V::R(z.re),
            V::CA(v) => V::RA(v.iter().map(|z| z.re).collect()),
        }
    }
    /// The real values of a real-or-real-part view (`_re`), as a vector of `n` points.
    pub fn re_vec(&self, n: usize) -> Vec<f64> {
        (0..n).map(|i| self.re_at(i)).collect()
    }
    pub fn c_vec(&self, n: usize) -> Vec<C64> {
        (0..n).map(|i| self.c_at(i)).collect()
    }
}

fn common_len(vs: &[&V]) -> Result<Option<usize>, String> {
    let mut n = None;
    for v in vs {
        if let Some(m) = v.len() {
            match n {
                None => n = Some(m),
                Some(k) if k != m => {
                    return Err(format!("operands of different length ({k}, {m})"));
                }
                _ => {}
            }
        }
    }
    Ok(n)
}

/// Elementwise binary op with dtype promotion: complex if either operand is complex.
pub fn bin(a: &V, b: &V, fr: impl Fn(f64, f64) -> f64, fc: impl Fn(C64, C64) -> C64) -> VResult {
    let n = common_len(&[a, b])?;
    Ok(if a.is_complex() || b.is_complex() {
        match n {
            None => V::C(fc(a.c_at(0), b.c_at(0))),
            Some(n) => V::CA((0..n).map(|i| fc(a.c_at(i), b.c_at(i))).collect()),
        }
    } else {
        match n {
            None => V::R(fr(a.re_at(0), b.re_at(0))),
            Some(n) => V::RA(
                (0..n)
                    .map(|i| {
                        let (x, y) = (a.re_at(i), b.re_at(i));
                        let r = fr(x, y);
                        if x.is_finite() && y.is_finite() {
                            wave_sat(r)
                        } else {
                            r
                        }
                    })
                    .collect(),
            ),
        }
    })
}

/// LTspice's saturation of real waveform results in `.meas` expressions: an operation on finite
/// waveform values that overflows gives +-1e308, not inf (probes front/parity/mw_exp, mw_ovf,
/// mw_log, var_tran d1); an infinite operand propagates (probe meas/f32meas `big`: inf from the
/// float32 raw times 1e-200 interpolates to NaN). Scalars (PARAM of constants and
/// measurements) keep IEEE inf.
pub const WAVE_BIG: f64 = 1e308;

pub fn wave_sat(x: f64) -> f64 {
    if x == f64::INFINITY {
        WAVE_BIG
    } else if x == f64::NEG_INFINITY {
        -WAVE_BIG
    } else {
        x
    }
}

/// Elementwise binary op on the real parts, real result.
pub fn bin_re(a: &V, b: &V, f: impl Fn(f64, f64) -> f64) -> VResult {
    let n = common_len(&[a, b])?;
    Ok(match n {
        None => V::R(f(a.re_at(0), b.re_at(0))),
        Some(n) => V::RA((0..n).map(|i| f(a.re_at(i), b.re_at(i))).collect()),
    })
}

/// Elementwise unary op preserving the dtype.
pub fn map(a: &V, fr: impl Fn(f64) -> f64, fc: impl Fn(C64) -> C64) -> V {
    match a {
        V::R(x) => V::R(fr(*x)),
        V::C(z) => V::C(fc(*z)),
        V::RA(v) => V::RA(
            v.iter()
                .map(|&x| {
                    if x.is_finite() {
                        wave_sat(fr(x))
                    } else {
                        fr(x)
                    }
                })
                .collect(),
        ),
        V::CA(v) => V::CA(v.iter().map(|&z| fc(z)).collect()),
    }
}

/// Elementwise op with a real result (abs, phase, real/imag parts).
pub fn map_to_re(a: &V, fr: impl Fn(f64) -> f64, fc: impl Fn(C64) -> f64) -> V {
    match a {
        V::R(x) => V::R(fr(*x)),
        V::C(z) => V::R(fc(*z)),
        V::RA(v) => V::RA(v.iter().map(|&x| fr(x)).collect()),
        V::CA(v) => V::RA(v.iter().map(|&z| fc(z)).collect()),
    }
}

/// Elementwise op on the real part (`f(_re(x))`), real result.
pub fn map_re(a: &V, f: impl Fn(f64) -> f64) -> V {
    match a {
        V::R(x) => V::R(f(*x)),
        V::C(z) => V::R(f(z.re)),
        V::RA(v) => V::RA(v.iter().map(|&x| f(x)).collect()),
        V::CA(v) => V::RA(v.iter().map(|z| f(z.re)).collect()),
    }
}

/// Elementwise op over any number of operands' real parts (table, limit, min/max, ...).
pub fn nary_re(args: &[&V], f: impl Fn(&[f64]) -> f64) -> VResult {
    let n = common_len(args)?;
    let mut buf = vec![0.0; args.len()];
    let mut at = |i: usize| {
        for (b, a) in buf.iter_mut().zip(args) {
            *b = a.re_at(i);
        }
        f(&buf)
    };
    Ok(match n {
        None => V::R(at(0)),
        Some(n) => V::RA((0..n).map(&mut at).collect()),
    })
}

/// `np.where(c > 0.5, a, b)` (condition on the real part).
pub fn select(c: &V, a: &V, b: &V) -> VResult {
    let n = common_len(&[c, a, b])?;
    let pick = |i: usize| c.re_at(i) > 0.5;
    Ok(if a.is_complex() || b.is_complex() {
        let f = |i: usize| if pick(i) { a.c_at(i) } else { b.c_at(i) };
        match n {
            None => V::C(f(0)),
            Some(n) => V::CA((0..n).map(f).collect()),
        }
    } else {
        let f = |i: usize| if pick(i) { a.re_at(i) } else { b.re_at(i) };
        match n {
            None => V::R(f(0)),
            Some(n) => V::RA((0..n).map(f).collect()),
        }
    })
}

/// Elementwise selection between complex operands by a predicate on the place and both (complex
/// min/max).
pub fn select_by(a: &V, b: &V, take_a: impl Fn(usize, C64, C64) -> bool) -> VResult {
    let n = common_len(&[a, b])?;
    let f = |i: usize| {
        let (x, y) = (a.c_at(i), b.c_at(i));
        if take_a(i, x, y) { x } else { y }
    };
    Ok(match n {
        None => V::C(f(0)),
        Some(n) => V::CA((0..n).map(f).collect()),
    })
}

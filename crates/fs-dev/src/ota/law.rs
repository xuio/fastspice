//! The OTA's static law: pure scalar functions, the spec for
//! T0 and T1 alike (declared shared). Only `+ - * /`, compares and `fs_libm::tanh`.
//!
//! Orientation: `I7` is the current INTO pin n7 (LTspice's `I7(Ax)`); the transconductance
//! stage is written as the current it SOURCES out of n7, `F(x)`, with the source-oriented
//! input `x = s * (V(n2) - V(n1) + Ref)`.

/// Transfer law of the transconductance stage.
#[derive(Clone, Debug, PartialEq)]
pub enum Law {
    /// `linear`: `F = g x` (every current limit ignored).
    Linear,
    /// Symmetric tanh between the limits: `F = c + w tanh(g x / w)` with
    /// `c = (Isrc + Isink)/2`, `w = |Isrc - Isink|/2`; `w = 0` gives `F = c`.
    Sym { c: f64, w: f64 },
    /// `asym`: `F = src tanh(g x / src)` for `x > 0`, `snk tanh(g x / snk)` otherwise; a zero
    /// limit makes its half zero (`src = max(Isrc, 0)`, `snk = max(-Isink, 0)`).
    Asym { src: f64, snk: f64 },
    /// Current table `tbl=(x0 y0 x1 y1 ..)` (also `G=table(..)`, a bare `table(..)`):
    /// `F = s * T(u)` with the multiplier scaling the OUTPUT, not the input, and `g`
    /// and every current limit ignored. `x0 y0 x1 y1 ..` flat, at least two pairs.
    Table(Box<[f64]>),
}

/// `(T(u), dT/du)` of a current table `t = [x0, y0, x1, y1, ..]` (at least two pairs;
/// probes `tests/decks/front/fe2/ota/s_tbl*`): plain piecewise-linear, no rounding;
/// `y0` at and below `x0`, the last `y` beyond the last `x`; in between the first segment `k`
/// (in the order given) with `u <= x[k+1]`. That scan is LTspice's for unsorted and repeated
/// `x` too (probes p3c, p3f). The chosen segment always has `x[k] < u <= x[k+1]`, so its width
/// is positive. A NaN `u` gives NaN.
#[inline]
pub fn table(t: &[f64], u: f64) -> (f64, f64) {
    if u.is_nan() {
        return (u, u);
    }
    if u <= t[0] {
        return (t[1], 0.0);
    }
    let mut k = 2;
    while k + 1 < t.len() {
        if u <= t[k] {
            let (x0, y0, x1, y1) = (t[k - 2], t[k - 1], t[k], t[k + 1]);
            let sl = (y1 - y0) / (x1 - x0);
            return (y0 + (y1 - y0) * (u - x0) / (x1 - x0), sl);
        }
        k += 2;
    }
    (t[t.len() - 1], 0.0)
}

/// `(F(x), dF/dx)` of the `g`-based laws (a [`Law::Table`] is evaluated by [`table`]).
#[inline]
pub fn stage(law: &Law, g: f64, x: f64) -> (f64, f64) {
    match *law {
        Law::Linear => (g * x, g),
        Law::Sym { c, w } => {
            if w > 0.0 {
                let t = fs_libm::tanh(g * x / w);
                (c + w * t, g * (1.0 - t * t))
            } else {
                (c, 0.0)
            }
        }
        Law::Asym { src, snk } => {
            let lim = if x > 0.0 { src } else { snk };
            if lim > 0.0 {
                let t = fs_libm::tanh(g * x / lim);
                (lim * t, g * (1.0 - t * t))
            } else {
                (0.0, 0.0)
            }
        }
        // `eval` and `ac` route a table to `table`; a misroute surfaces as a non-finite stamp
        Law::Table(_) => {
            debug_assert!(false, "OTA table law evaluated through stage()");
            (f64::NAN, f64::NAN)
        }
    }
}

/// Output clamp current into n7 and its derivative at `v = V(n7) - V(n8)`: above `vhigh`
/// (checked first) `gcl * (xh - eps/2)`, with a quadratic `gcl * xh^2/(2 eps)` while
/// `xh < eps`; below `vlow` the mirror image; zero in between.
#[inline]
pub fn clamp(v: f64, vhigh: f64, vlow: f64, gcl: f64, eps: f64) -> (f64, f64) {
    let xh = v - vhigh;
    if xh > 0.0 {
        return if xh < eps {
            (gcl * (xh * xh / (2.0 * eps)), gcl * (xh / eps))
        } else {
            (gcl * (xh - eps / 2.0), gcl)
        };
    }
    let xl = vlow - v;
    if xl > 0.0 {
        if xl < eps {
            (-(gcl * (xl * xl / (2.0 * eps))), gcl * (xl / eps))
        } else {
            (-(gcl * (xl - eps / 2.0)), gcl)
        }
    } else {
        (0.0, 0.0)
    }
}

/// The input multiplier formed by n3, n4.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mult {
    /// n3 and n4 are one node: factor 1.
    None,
    /// `f = V(n3) - V(n4)`.
    Lin,
    /// `reciprocal=R`: `R / f`, `|f|` clipped below at [`RECIP_CLIP`] keeping its sign
    /// (`f = 0` counts as positive).
    Recip(f64),
}

/// The fixed clip of `|V(n3) - V(n4)|` under `reciprocal=` (probes s_recip: the same for
/// R = 10u, 1m, -0.9m, -1m, 2, -5).
pub const RECIP_CLIP: f64 = 1e-3;

/// `(m, dm/df)` at `f = V(n3) - V(n4)`.
#[inline]
pub fn mult(m: Mult, f: f64) -> (f64, f64) {
    match m {
        Mult::None => (1.0, 0.0),
        Mult::Lin => (f, 1.0),
        Mult::Recip(r) => {
            if f >= RECIP_CLIP || f <= -RECIP_CLIP {
                (r / f, -(r / (f * f)))
            } else if f >= 0.0 {
                (r / RECIP_CLIP, 0.0)
            } else {
                (r / -RECIP_CLIP, 0.0)
            }
        }
    }
}

/// Rmux select threshold on the multiplier (probes s_mux: 0.5 selects, 0.4999999 does not;
/// independent of Vt, Vhigh/Vlow, Ref).
pub const MUX_ON: f64 = 0.5;
/// Powerup threshold: on when the value exceeds it (probes s_powerup: 0.5 is off,
/// 0.5000001 on).
pub const POWERUP_ON: f64 = 0.5;

/// Per-instance constants of the law.
#[derive(Clone, Debug, PartialEq)]
pub struct Par {
    pub law: Law,
    pub g: f64,
    pub refv: f64,
    pub mult: Mult,
    /// `1/Rmux` when the mux is active (n3, n4 distinct and `rmux=` given), else 0.
    pub gmux: f64,
    pub ioffset: f64,
    /// `1/Rout`, or gmin when Rout is not given.
    pub gout: f64,
    pub vhigh: f64,
    pub vlow: f64,
    pub gcl: f64,
    pub eps: f64,
}

/// Switches of one evaluation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sw {
    /// Powerup on (or no Powerup).
    pub pu: bool,
    /// `ic=0` at an operating point: the transconductance current is removed (`s = 0`).
    pub ic_op: bool,
    /// Forced mux selection (hold guard); `None` = from the multiplier.
    pub mux: Option<bool>,
    /// Forced reciprocal side (`true` = negative; hold guard): a side other than the one of
    /// `f` gives that side's clipped value with derivative 0.
    pub neg: Option<bool>,
}

impl Sw {
    pub fn on(pu: bool, ic_op: bool) -> Sw {
        Sw {
            pu,
            ic_op,
            mux: None,
            neg: None,
        }
    }
}

/// Static result: `I7` and its partial derivatives by `[V(n1), V(n2), V(n3), V(n4), V(n7),
/// V(n8)]`, plus the discontinuous selections taken (for decisions and NONCON).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Out {
    pub i7: f64,
    pub d: [f64; 6],
    /// Mux selected (`m >= 0.5`).
    pub mux_on: bool,
    /// The multiplier value (crossing of the mux decision is `m - 0.5`).
    pub m: f64,
    /// The source-oriented stage input `x` (crossing of the asym kink).
    pub x: f64,
}

/// `dF/dx` as LTspice's `.ac` reads it (probes `tests/decks/ac/ac_ota*`): the
/// tanh slope as `g / cosh^2` (accurate deep in the limits, where `1 - t^2` loses every digit:
/// LTspice gives 1.5e-17 at `g x / w = 20`), and the asym side `src` at `x = 0`.
#[inline]
pub fn stage_slope_ac(law: &Law, g: f64, x: f64) -> f64 {
    let sech2 = |y: f64| {
        let c = fs_libm::cosh(y);
        1.0 / (c * c)
    };
    match *law {
        Law::Linear => g,
        Law::Sym { w, .. } => {
            if w > 0.0 {
                g * sech2(g * x / w)
            } else {
                0.0
            }
        }
        Law::Asym { src, snk } => {
            let lim = if x >= 0.0 { src } else { snk };
            if lim > 0.0 {
                g * sech2(g * x / lim)
            } else {
                0.0
            }
        }
        Law::Table(_) => {
            debug_assert!(false, "OTA table law evaluated through stage_slope_ac()");
            f64::NAN
        }
    }
}

/// Small-signal derivatives of `I7` by `[V(n1), V(n2), V(n3), V(n4), V(n7), V(n8)]` at the
/// operating point `v`, as LTspice's `.ac` stamps them (probes
/// `ac_ota*`). They differ from the Newton Jacobian of [`eval`] in five measured points:
/// Powerup is ignored (the stage is linearized as powered on); the multiplier column is
/// `dF * u * D` with `D = 1` for `n3 - n4` (also with the mux off) and `D = -s^2/R` for
/// `reciprocal=R` (`s` the effective factor: `R/fc` incl. the clip zone, 1/0 under the mux);
/// the hard clamp kink counts as inside (`v >= Vhigh`, `v <= Vlow`); the tanh slope is
/// [`stage_slope_ac`]. `ic_op` (`ic=0`) removes the stage as at the operating point.
pub fn ac(p: &Par, ic_op: bool, v: &[f64; 6]) -> [f64; 6] {
    let u = v[1] - v[0] + p.refv;
    let f = v[2] - v[3];
    let (mut s, gmx) = if p.gmux > 0.0 {
        let on = mult(p.mult, f).0 >= MUX_ON;
        (if on { 1.0 } else { 0.0 }, if on { p.gmux } else { 0.0 })
    } else {
        (mult(p.mult, f).0, 0.0)
    };
    let mut d = match p.mult {
        Mult::None => 0.0,
        Mult::Lin => 1.0,
        Mult::Recip(r) => -(s * s) / r,
    };
    if ic_op {
        s = 0.0;
        d = 0.0;
    }
    let (gin, gm) = if let Law::Table(t) = &p.law {
        // F = s T(u) [I: the Newton derivatives]
        let (y, dy) = table(t, u);
        (dy * s, y * d)
    } else {
        let dfx = stage_slope_ac(&p.law, p.g, s * u);
        (dfx * s, dfx * (u * d))
    };
    let vo = v[4] - v[5];
    let (xh, xl) = (vo - p.vhigh, p.vlow - vo);
    let dcl = if xh >= 0.0 {
        if xh < p.eps {
            p.gcl * (xh / p.eps)
        } else {
            p.gcl
        }
    } else if xl >= 0.0 {
        if xl < p.eps {
            p.gcl * (xl / p.eps)
        } else {
            p.gcl
        }
    } else {
        0.0
    };
    let go = p.gout + gmx + dcl;
    [gin, -gin, -gm, gm, go, -go]
}

/// The static law at pin voltages `v = [V(n1), V(n2), V(n3), V(n4), V(n7), V(n8)]`.
#[inline]
pub fn eval(p: &Par, sw: Sw, v: &[f64; 6]) -> Out {
    let u = v[1] - v[0] + p.refv;
    let f = v[2] - v[3];
    let (m, dm) = match (p.mult, sw.neg) {
        (Mult::Recip(r), Some(neg)) if neg != (f < 0.0) => {
            (r / if neg { -RECIP_CLIP } else { RECIP_CLIP }, 0.0)
        }
        _ => mult(p.mult, f),
    };
    let (mut s, mut ds, gmx, mux_on) = if p.gmux > 0.0 {
        let on = sw.mux.unwrap_or(m >= MUX_ON);
        (
            if on { 1.0 } else { 0.0 },
            0.0,
            if on { p.gmux } else { 0.0 },
            on,
        )
    } else {
        (m, dm, 0.0, false)
    };
    if !sw.pu || sw.ic_op {
        s = 0.0;
        ds = 0.0;
    }
    let x = s * u;
    let (fx, gin, gm) = if let Law::Table(t) = &p.law {
        // the multiplier scales the table's output: F = s T(u)
        let (y, dy) = table(t, u);
        (s * y, dy * s, y * ds)
    } else {
        let (fx, dfx) = stage(&p.law, p.g, x);
        (fx, dfx * s, dfx * (u * ds))
    };
    let vo = v[4] - v[5];
    let (icl, dcl) = clamp(vo, p.vhigh, p.vlow, p.gcl, p.eps);
    let ioff = if sw.pu { p.ioffset } else { 0.0 };
    let gl = p.gout + gmx;
    let i7 = -fx - ioff + gl * vo + icl;
    let go = gl + dcl;
    Out {
        i7,
        d: [gin, -gin, -gm, gm, go, -go],
        mux_on,
        m,
        x,
    }
}

//! Exact response of a lossy line between a resistive source and an RC load: numerical inverse
//! Laplace transform of the telegrapher's equations. Shares nothing with the fit or the stepper.

#![allow(dead_code)]

pub const PI: f64 = std::f64::consts::PI;

/// The larger one; a NaN stays (`f64::max` drops it).
pub fn top(m: f64, v: f64) -> f64 {
    if v > m || v.is_nan() { v } else { m }
}

#[derive(Clone, Copy)]
pub struct Z(pub f64, pub f64);
impl std::ops::Add for Z {
    type Output = Z;
    fn add(self, o: Z) -> Z {
        Z(self.0 + o.0, self.1 + o.1)
    }
}
impl std::ops::Sub for Z {
    type Output = Z;
    fn sub(self, o: Z) -> Z {
        Z(self.0 - o.0, self.1 - o.1)
    }
}
impl std::ops::Mul for Z {
    type Output = Z;
    fn mul(self, o: Z) -> Z {
        Z(self.0 * o.0 - self.1 * o.1, self.0 * o.1 + self.1 * o.0)
    }
}
impl std::ops::Div for Z {
    type Output = Z;
    fn div(self, o: Z) -> Z {
        let d = o.0 * o.0 + o.1 * o.1;
        Z(
            (self.0 * o.0 + self.1 * o.1) / d,
            (self.1 * o.0 - self.0 * o.1) / d,
        )
    }
}
impl Z {
    pub fn k(self, k: f64) -> Z {
        Z(self.0 * k, self.1 * k)
    }
    pub fn exp(self) -> Z {
        let e = fs_libm::exp(self.0);
        Z(e * fs_libm::cos(self.1), e * fs_libm::sin(self.1))
    }
    /// Principal root.
    pub fn sqrt(self) -> Z {
        let m = fs_libm::hypot(self.0, self.1);
        let big = ((m + self.0.abs()) * 0.5).sqrt();
        if big == 0.0 {
            return Z(0.0, 0.0);
        }
        let small = self.1.abs() * 0.5 / big;
        let (re, im) = if self.0 >= 0.0 {
            (big, small)
        } else {
            (small, big)
        };
        Z(re, if self.1 < 0.0 { -im } else { im })
    }
}

pub const ONE: Z = Z(1.0, 0.0);

/// One line (or one mode of a symmetric pair) with its ends.
#[derive(Clone, Copy)]
pub struct Case {
    pub r: f64,
    pub rs: f64,
    pub l: f64,
    pub c: f64,
    pub len: f64,
    pub source: f64,
    pub load: f64,
    pub cap: f64,
    /// `r sqrt(1 + s rs^2 / (pi r^2))` (a finite L at 0 Hz) instead of `r + (1 + j) sqrt(f) rs`.
    pub flat: bool,
}

pub const TD: f64 = 0.1e-9;
pub const EDGE: f64 = 100e-12;

/// Voltages at both ends at the times `t` for one edge 0 to 1 V at [`TD`], linear in [`EDGE`].
pub fn exact(q: &Case, t: &[f64], stop: f64) -> Vec<(f64, f64)> {
    let period = 2.0 * stop;
    let damp = 16.0 / period;
    let count = (1e12 * period) as usize;
    let spectrum: Vec<(f64, Z, Z)> = (0..count)
        .map(|k| {
            let w = 2.0 * PI * k as f64 / period;
            let s = Z(damp, w);
            // (1 + j) sqrt(f) = sqrt(s / pi)
            let r = if q.flat {
                (ONE + s.k(q.rs * q.rs / (PI * q.r * q.r))).sqrt().k(q.r)
            } else {
                Z(q.r, 0.0) + s.k(1.0 / PI).sqrt().k(q.rs)
            };
            let z = r + s.k(q.l);
            let y = s.k(q.c);
            let (g, zc) = ((z * y).sqrt(), (z / y).sqrt());
            let e = g.k(-2.0 * q.len).exp();
            // v = e^(-g x) + rho e^(-g (2 len - x)) times the incident wave
            let zl = ONE / (Z(1.0 / q.load, 0.0) + s.k(q.cap));
            let rho = (zl - zc) / (zl + zc);
            let near = ONE + rho * e;
            let i = (ONE - rho * e) / zc;
            let u = (s.k(-TD).exp() * (ONE - s.k(-EDGE).exp())) / (s * s).k(EDGE);
            let inc = u / (near + i.k(q.source));
            let half = if k == 0 { 0.5 } else { 1.0 };
            let far = g.k(-q.len).exp() * (ONE + rho);
            (w, (inc * near).k(half), (inc * far).k(half))
        })
        .collect();
    t.iter()
        .map(|&t| {
            let (mut a, mut b) = (0.0, 0.0);
            for (w, n, f) in &spectrum {
                let (c, s) = (fs_libm::cos(w * t), fs_libm::sin(w * t));
                a += n.0 * c - n.1 * s;
                b += f.0 * c - f.1 * s;
            }
            let k = 2.0 / period * fs_libm::exp(damp * t);
            (a * k, b * k)
        })
        .collect()
}

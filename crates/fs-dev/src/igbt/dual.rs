//! A value with its four slopes, in (Vce, Vge, Vbc, u): the equations of the IGBT are written
//! once and their derivatives cannot disagree with them.

use std::ops::{Add, Div, Mul, Neg, Sub};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct D {
    pub x: f64,
    pub d: [f64; 4],
}

impl D {
    #[inline]
    pub const fn c(x: f64) -> D {
        D { x, d: [0.0; 4] }
    }
    /// Independent variable `k`.
    #[inline]
    pub fn var(x: f64, k: usize) -> D {
        let mut d = [0.0; 4];
        d[k] = 1.0;
        D { x, d }
    }
    /// `f(self)` from its value and slope.
    #[inline]
    pub fn map(self, x: f64, dx: f64) -> D {
        D {
            x,
            d: self.d.map(|v| v * dx),
        }
    }
    pub fn sqrt(self) -> D {
        let r = fs_libm::sqrt(self.x);
        self.map(r, 0.5 / r)
    }
    pub fn ln_1p(self) -> D {
        self.map(fs_libm::log1p(self.x), 1.0 / (1.0 + self.x))
    }
    pub fn exp(self) -> D {
        let e = fs_libm::exp(self.x);
        self.map(e, e)
    }
}

impl Add for D {
    type Output = D;
    #[inline]
    fn add(self, o: D) -> D {
        D {
            x: self.x + o.x,
            d: std::array::from_fn(|i| self.d[i] + o.d[i]),
        }
    }
}
impl Sub for D {
    type Output = D;
    #[inline]
    fn sub(self, o: D) -> D {
        D {
            x: self.x - o.x,
            d: std::array::from_fn(|i| self.d[i] - o.d[i]),
        }
    }
}
#[allow(clippy::suspicious_arithmetic_impl)] // product and quotient rule
impl Mul for D {
    type Output = D;
    #[inline]
    fn mul(self, o: D) -> D {
        D {
            x: self.x * o.x,
            d: std::array::from_fn(|i| self.d[i] * o.x + self.x * o.d[i]),
        }
    }
}
#[allow(clippy::suspicious_arithmetic_impl)] // product and quotient rule
impl Div for D {
    type Output = D;
    #[inline]
    fn div(self, o: D) -> D {
        let q = self.x / o.x;
        D {
            x: q,
            d: std::array::from_fn(|i| (self.d[i] - q * o.d[i]) / o.x),
        }
    }
}
impl Neg for D {
    type Output = D;
    #[inline]
    fn neg(self) -> D {
        D {
            x: -self.x,
            d: self.d.map(|v| -v),
        }
    }
}
impl Add<f64> for D {
    type Output = D;
    #[inline]
    fn add(self, o: f64) -> D {
        D {
            x: self.x + o,
            d: self.d,
        }
    }
}
impl Mul<f64> for D {
    type Output = D;
    #[inline]
    fn mul(self, o: f64) -> D {
        D {
            x: self.x * o,
            d: self.d.map(|v| v * o),
        }
    }
}

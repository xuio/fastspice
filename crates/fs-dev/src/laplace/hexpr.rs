//! Complex evaluation of a non-rational H(s) ([`fs_ir::HExpr`]).
//!
//! Principal branches; every real function comes from fs-libm (bit-identical on all platforms;
//! one evaluation per frequency, shared by all tiers).

use fs_ir::{HBin, HExpr, HFn};

/// A complex number `(re, im)`.
pub type C = (f64, f64);

fn add(a: C, b: C) -> C {
    (a.0 + b.0, a.1 + b.1)
}

fn sub(a: C, b: C) -> C {
    (a.0 - b.0, a.1 - b.1)
}

// Real operands (H(0), s = 0) stay in real arithmetic, as LTspice evaluates H at DC: no NaN
// from `inf * 0` cross terms (`1/(1+ln(s))` at s = 0 is -0, finite; LTspice 17.2.4 inf.net,
// reports only `1/sqrt(s)`).
fn mul(a: C, b: C) -> C {
    if a.1 == 0.0 && b.1 == 0.0 {
        return (a.0 * b.0, 0.0);
    }
    (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0)
}

fn div(a: C, b: C) -> C {
    if a.1 == 0.0 && b.1 == 0.0 {
        return (a.0 / b.0, 0.0);
    }
    let d = b.0 * b.0 + b.1 * b.1;
    ((a.0 * b.0 + a.1 * b.1) / d, (a.1 * b.0 - a.0 * b.1) / d)
}

fn exp(z: C) -> C {
    let m = fs_libm::exp(z.0);
    if z.1 == 0.0 {
        return (m, 0.0);
    }
    (m * fs_libm::cos(z.1), m * fs_libm::sin(z.1))
}

fn ln(z: C) -> C {
    (
        fs_libm::log(fs_libm::hypot(z.0, z.1)),
        fs_libm::atan2(z.1, z.0),
    )
}

fn sqrt(z: C) -> C {
    if z.1 == 0.0 && z.0 >= 0.0 {
        return (fs_libm::sqrt(z.0), 0.0);
    }
    let r = fs_libm::hypot(z.0, z.1);
    let re = fs_libm::sqrt((r + z.0) * 0.5);
    let im = fs_libm::sqrt((r - z.0) * 0.5);
    (re, if z.1 < 0.0 { -im } else { im })
}

/// `cosh(x)`, `sinh(x)` of a real `x` from exp.
fn chsh(x: f64) -> (f64, f64) {
    let (e, f) = (fs_libm::exp(x), fs_libm::exp(-x));
    ((e + f) * 0.5, (e - f) * 0.5)
}

fn powc(a: C, b: C) -> C {
    // integer exponents by repeated products (exact for polynomials in s)
    if b.1 == 0.0 && b.0 == b.0.trunc() && b.0.abs() <= 64.0 {
        let mut r = (1.0, 0.0);
        for _ in 0..b.0.abs() as u32 {
            r = mul(r, a);
        }
        return if b.0 < 0.0 { div((1.0, 0.0), r) } else { r };
    }
    if a == (0.0, 0.0) {
        return if b.0 > 0.0 {
            (0.0, 0.0)
        } else {
            (f64::NAN, f64::NAN)
        };
    }
    exp(mul(b, ln(a)))
}

/// A `FREQ` table at `w` = 2 pi f (LTspice 26.2.1, `.ac`): between two rows the size in dB is
/// linear in log f (in f after a row at 0 Hz) and the phase linear in f; outside, the end row. At
/// `w` = 0 the size of the first row, with the sign of its phase nearer to 0 or 180 degrees (a
/// real gain; LTspice's operating point ignores the table, as with LAPLACE).
fn table(rows: &[[f64; 3]], w: f64) -> C {
    let polar = |db: f64| fs_libm::exp(db * (core::f64::consts::LN_10 / 20.0));
    if w == 0.0 {
        let turn = rows[0][2] / 360.0;
        let near0 = (turn - (turn + 0.5).floor()).abs() <= 0.25;
        return (polar(rows[0][1]) * if near0 { 1.0 } else { -1.0 }, 0.0);
    }
    if w < 0.0 {
        let (re, im) = table(rows, -w);
        return (re, -im);
    }
    let f = w / (2.0 * core::f64::consts::PI);
    let k = rows.partition_point(|r| r[0] <= f);
    let (db, deg) = if k == 0 || k == rows.len() {
        let r = rows[k.saturating_sub(1)];
        (r[1], r[2])
    } else {
        let ([f0, d0, p0], [f1, d1, p1]) = (rows[k - 1], rows[k]);
        let t = (f - f0) / (f1 - f0);
        let u = if f0 > 0.0 {
            fs_libm::log(f / f0) / fs_libm::log(f1 / f0)
        } else {
            t
        };
        (d0 + u * (d1 - d0), p0 + t * (p1 - p0))
    };
    let (m, a) = (polar(db), deg * (core::f64::consts::PI / 180.0));
    (m * fs_libm::cos(a), m * fs_libm::sin(a))
}

/// H(s) at the complex `s`.
pub fn eval(h: &HExpr, s: C) -> C {
    match h {
        HExpr::K(x) => (*x, 0.0),
        HExpr::S => s,
        HExpr::Table(rows) => table(rows, s.1),
        HExpr::Neg(a) => {
            let z = eval(a, s);
            (-z.0, -z.1)
        }
        HExpr::Bin(op, a, b) => {
            let (x, y) = (eval(a, s), eval(b, s));
            match op {
                HBin::Add => add(x, y),
                HBin::Sub => sub(x, y),
                HBin::Mul => mul(x, y),
                HBin::Div => div(x, y),
                HBin::Pow => powc(x, y),
            }
        }
        HExpr::Fn(f, a) => {
            let z = eval(a, s);
            match f {
                HFn::Sqrt => sqrt(z),
                HFn::Exp => exp(z),
                HFn::Ln => ln(z),
                HFn::Log10 => {
                    let l = ln(z);
                    let k = core::f64::consts::LN_10;
                    (l.0 / k, l.1 / k)
                }
                HFn::Sin => {
                    let (ch, sh) = chsh(z.1);
                    (fs_libm::sin(z.0) * ch, fs_libm::cos(z.0) * sh)
                }
                HFn::Cos => {
                    let (ch, sh) = chsh(z.1);
                    (fs_libm::cos(z.0) * ch, -(fs_libm::sin(z.0) * sh))
                }
                HFn::Sinh => {
                    let (ch, sh) = chsh(z.0);
                    (fs_libm::cos(z.1) * sh, fs_libm::sin(z.1) * ch)
                }
                HFn::Cosh => {
                    let (ch, sh) = chsh(z.0);
                    (fs_libm::cos(z.1) * ch, fs_libm::sin(z.1) * sh)
                }
                HFn::Tanh => {
                    // (1 - e^{-2z}) / (1 + e^{-2z}) for re z >= 0 (no overflow), odd symmetry
                    let neg = z.0 < 0.0;
                    let w = if neg { (z.0, z.1) } else { (-z.0, -z.1) };
                    let t = exp((2.0 * w.0, 2.0 * w.1));
                    let r = div(sub((1.0, 0.0), t), add((1.0, 0.0), t));
                    if neg { (-r.0, -r.1) } else { r }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs_ir::HExpr::*;

    fn bx(h: HExpr) -> Box<HExpr> {
        Box::new(h)
    }

    #[test]
    fn functions_of_jw() {
        let close = |a: C, b: C| (a.0 - b.0).abs() < 1e-13 && (a.1 - b.1).abs() < 1e-13;
        // sqrt(j) = (1+j)/sqrt2
        let r = 0.5f64.sqrt();
        assert!(close(eval(&Fn(HFn::Sqrt, bx(S)), (0.0, 1.0)), (r, r)));
        // exp(-s) at s = j*pi/2 = -j
        let e = Fn(HFn::Exp, bx(Neg(bx(S))));
        assert!(close(
            eval(&e, (0.0, core::f64::consts::FRAC_PI_2)),
            (0.0, -1.0)
        ));
        // ln(j) = j*pi/2
        assert!(close(
            eval(&Fn(HFn::Ln, bx(S)), (0.0, 1.0)),
            (0.0, core::f64::consts::FRAC_PI_2)
        ));
        // tanh(j*pi/4) = j
        let t = eval(&Fn(HFn::Tanh, bx(S)), (0.0, core::f64::consts::FRAC_PI_4));
        assert!(close(t, (0.0, 1.0)), "{t:?}");
        // cosh(j)^2 - sinh(j)^2 = 1 at s = 0.3 + 0.7j
        let s = (0.3, 0.7);
        let (c, h) = (
            eval(&Fn(HFn::Cosh, bx(S)), s),
            eval(&Fn(HFn::Sinh, bx(S)), s),
        );
        assert!(close(sub(mul(c, c), mul(h, h)), (1.0, 0.0)));
        // s**0.5 = sqrt(s); s**2 exact
        let p = Bin(HBin::Pow, bx(S), bx(K(0.5)));
        assert!(close(eval(&p, (0.0, 1.0)), (r, r)));
        let p2 = Bin(HBin::Pow, bx(S), bx(K(2.0)));
        assert_eq!(eval(&p2, (0.0, 3.0)), (-9.0, 0.0));
        // H(0) of exp(-s*1u)/(1+sqrt(s)) is 1
        let h = Bin(
            HBin::Div,
            bx(Fn(
                HFn::Exp,
                bx(Bin(HBin::Mul, bx(Neg(bx(S))), bx(K(1e-6)))),
            )),
            bx(Bin(HBin::Add, bx(K(1.0)), bx(Fn(HFn::Sqrt, bx(S))))),
        );
        assert_eq!(eval(&h, (0.0, 0.0)), (1.0, 0.0));
    }

    /// H(0) in real arithmetic (LTspice 17.2.4 inf.net): `1/sqrt(s)` is not
    /// finite ("Trouble evaluating Laplacian at DC."), `1/(1+ln(s))` is -0 (no message).
    #[test]
    fn dc_value_is_real_arithmetic() {
        let inv_sqrt = Bin(HBin::Div, bx(K(1.0)), bx(Fn(HFn::Sqrt, bx(S))));
        assert_eq!(eval(&inv_sqrt, (0.0, 0.0)), (f64::INFINITY, 0.0));
        let inv_ln = Bin(
            HBin::Div,
            bx(K(1.0)),
            bx(Bin(HBin::Add, bx(K(1.0)), bx(Fn(HFn::Ln, bx(S))))),
        );
        let z = eval(&inv_ln, (0.0, 0.0));
        assert!(z.0 == 0.0 && z.1 == 0.0, "{z:?}");
    }
}

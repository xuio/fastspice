//! Rational Laplace transfer functions (ported from the reference converter).
//!
//! H(s) is expanded numerically into num(s)/den(s), ascending powers of s: products, sums,
//! quotients and integer powers of `s`, constants (parameters folded exactly), and `if()` with
//! an s-free condition. Anything else (`exp(-s*T)`, `sqrt(s)`, non-integer powers) is not
//! rational and is declined (`lt:laplace:non-rational`). Common factors `s^k` are cancelled;
//! an improper H (more zeros than poles) is declined. LTspice itself convolves with an
//! FFT-derived impulse response.

use crate::ast::{Ast, BinOp};
use crate::elab::{LErr, decline};
use fs_ir::{HBin, HExpr, HFn};

#[derive(Clone, Debug, PartialEq)]
pub struct Rat {
    pub num: Vec<f64>,
    pub den: Vec<f64>,
}

/// Drop trailing (highest-power) zeros, keep at least one coefficient (numpy `_trim`).
fn trim(mut p: Vec<f64>) -> Vec<f64> {
    while p.len() > 1 && *p.last().expect("non-empty") == 0.0 {
        p.pop();
    }
    if p.is_empty() {
        p.push(0.0);
    }
    p
}

fn polymul(a: &[f64], b: &[f64]) -> Vec<f64> {
    let mut out = vec![0.0; a.len() + b.len() - 1];
    for (k, o) in out.iter_mut().enumerate() {
        let mut acc = 0.0;
        let lo = k.saturating_sub(b.len() - 1);
        let hi = k.min(a.len() - 1);
        for i in lo..=hi {
            acc += a[i] * b[k - i];
        }
        *o = acc;
    }
    trim(out)
}

fn polyadd(a: &[f64], b: &[f64]) -> Vec<f64> {
    let n = a.len().max(b.len());
    trim(
        (0..n)
            .map(|i| a.get(i).copied().unwrap_or(0.0) + b.get(i).copied().unwrap_or(0.0))
            .collect(),
    )
}

fn not_rational(why: impl Into<String>) -> LErr {
    decline(
        "lt:laplace:non-rational",
        format!("Laplace H(s) is not rational: {}", why.into()),
    )
}

impl Rat {
    pub fn new(num: Vec<f64>, den: Vec<f64>) -> Rat {
        Rat {
            num: trim(num),
            den: trim(den),
        }
    }
    fn konst(v: f64) -> Rat {
        Rat::new(vec![v], vec![1.0])
    }
    fn add(&self, o: &Rat) -> Rat {
        Rat::new(
            polyadd(&polymul(&self.num, &o.den), &polymul(&o.num, &self.den)),
            polymul(&self.den, &o.den),
        )
    }
    fn neg(&self) -> Rat {
        Rat::new(self.num.iter().map(|x| -x).collect(), self.den.clone())
    }
    fn mul(&self, o: &Rat) -> Rat {
        Rat::new(polymul(&self.num, &o.num), polymul(&self.den, &o.den))
    }
    fn div(&self, o: &Rat) -> Result<Rat, LErr> {
        if o.num.iter().all(|&x| x == 0.0) {
            return Err(not_rational("division by zero"));
        }
        Ok(Rat::new(
            polymul(&self.num, &o.den),
            polymul(&self.den, &o.num),
        ))
    }
    fn powi(&self, k: i64) -> Result<Rat, LErr> {
        let mut r = Rat::konst(1.0);
        let base = if k >= 0 {
            self.clone()
        } else {
            Rat::konst(1.0).div(self)?
        };
        for _ in 0..k.unsigned_abs() {
            r = r.mul(&base);
        }
        Ok(r)
    }
}

fn has_s(a: &Ast) -> bool {
    a.mentions("s")
}

/// Expand `h`; `konst` folds s-free subtrees to numbers (LTspice parameter semantics).
pub fn rational(h: &Ast, konst: &mut dyn FnMut(&Ast) -> Result<f64, LErr>) -> Result<Rat, LErr> {
    if !has_s(h) {
        return Ok(Rat::konst(konst(h)?));
    }
    match h {
        Ast::Name(_) => Ok(Rat::new(vec![0.0, 1.0], vec![1.0])),
        Ast::Un('-', a) => Ok(rational(a, konst)?.neg()),
        Ast::Un('+', a) => rational(a, konst),
        Ast::Bin(BinOp::Pow, a, e) => {
            if has_s(e) {
                return Err(not_rational("power with s in the exponent"));
            }
            let ev = konst(e)?;
            if ev != ev.trunc() || ev.abs() > 64.0 {
                return Err(not_rational("non-integer power of s"));
            }
            rational(a, konst)?.powi(ev as i64)
        }
        Ast::Bin(op @ (BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div), a, b) => {
            let x = rational(a, konst)?;
            let y = rational(b, konst)?;
            match op {
                BinOp::Add => Ok(x.add(&y)),
                BinOp::Sub => Ok(x.add(&y.neg())),
                BinOp::Mul => Ok(x.mul(&y)),
                _ => x.div(&y),
            }
        }
        Ast::Call(n, args) if n == "if" && args.len() == 3 && !has_s(&args[0]) => {
            let c = konst(&args[0])?;
            rational(if c > 0.5 { &args[1] } else { &args[2] }, konst)
        }
        _ => Err(not_rational("unsupported operation on s")),
    }
}

/// A non-rational `h` as a tree of s for direct evaluation at s = jω (`.ac` and the OP
/// only, the device declines it in `.tran`). Same constant folding as [`rational`]; functions of s
/// limited to [`HFn`]; anything else stays `lt:laplace:non-rational`.
pub fn direct(h: &Ast, konst: &mut dyn FnMut(&Ast) -> Result<f64, LErr>) -> Result<HExpr, LErr> {
    if !has_s(h) {
        return Ok(HExpr::K(konst(h)?));
    }
    let b = |x: HExpr| Box::new(x);
    Ok(match h {
        Ast::Name(_) => HExpr::S,
        Ast::Un('-', a) => HExpr::Neg(b(direct(a, konst)?)),
        Ast::Un('+', a) => direct(a, konst)?,
        Ast::Bin(op @ (BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Pow), x, y) => {
            let op = match op {
                BinOp::Add => HBin::Add,
                BinOp::Sub => HBin::Sub,
                BinOp::Mul => HBin::Mul,
                BinOp::Div => HBin::Div,
                _ => HBin::Pow,
            };
            HExpr::Bin(op, b(direct(x, konst)?), b(direct(y, konst)?))
        }
        Ast::Call(n, args) if n == "if" && args.len() == 3 && !has_s(&args[0]) => {
            let c = konst(&args[0])?;
            direct(if c > 0.5 { &args[1] } else { &args[2] }, konst)?
        }
        Ast::Tern(c, x, y) if !has_s(c) => {
            let c = konst(c)?;
            direct(if c > 0.5 { x } else { y }, konst)?
        }
        Ast::Call(n, args) if matches!(n.as_str(), "pow" | "pwr") && args.len() == 2 => HExpr::Bin(
            HBin::Pow,
            b(direct(&args[0], konst)?),
            b(direct(&args[1], konst)?),
        ),
        Ast::Call(n, args) if args.len() == 1 => {
            let f = match n.as_str() {
                "sqrt" => HFn::Sqrt,
                "exp" => HFn::Exp,
                "ln" | "log" => HFn::Ln,
                "log10" => HFn::Log10,
                "sin" => HFn::Sin,
                "cos" => HFn::Cos,
                "sinh" => HFn::Sinh,
                "cosh" => HFn::Cosh,
                "tanh" => HFn::Tanh,
                _ => return Err(not_rational(format!("{n}() of s is not supported"))),
            };
            HExpr::Fn(f, b(direct(&args[0], konst)?))
        }
        _ => return Err(not_rational("unsupported operation on s")),
    })
}

/// Cancel common powers of s; decline improper transfer functions. Ascending powers.
pub fn normalize(r: Rat) -> Result<(Vec<f64>, Vec<f64>), LErr> {
    let (mut num, mut den) = (r.num, r.den);
    while num.len() > 1 && den.len() > 1 && num[0] == 0.0 && den[0] == 0.0 {
        num.remove(0);
        den.remove(0);
    }
    if num.len() > den.len() {
        return Err(decline(
            "lt:laplace:improper",
            "improper Laplace transfer function (more zeros than poles)",
        ));
    }
    Ok((num, den))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::parse;

    fn k(a: &Ast) -> Result<f64, LErr> {
        match a {
            Ast::Num(v) => Ok(*v),
            Ast::Un('-', x) => k(x).map(|v| -v),
            Ast::Bin(BinOp::Mul, x, y) => Ok(k(x)? * k(y)?),
            Ast::Bin(BinOp::Div, x, y) => Ok(k(x)? / k(y)?),
            _ => Err(decline("t", "t")),
        }
    }

    #[test]
    fn first_order() {
        let h = parse("1/(1+s*1u)").unwrap();
        let r = rational(&h, &mut k).unwrap();
        assert_eq!(normalize(r).unwrap(), (vec![1.0], vec![1.0, 1e-6]));
        let h = parse("s/(s*s+2*s+1)").unwrap();
        let r = rational(&h, &mut k).unwrap();
        assert_eq!(normalize(r).unwrap(), (vec![0.0, 1.0], vec![1.0, 2.0, 1.0]));
        let h = parse("s**2/s").unwrap();
        let r = rational(&h, &mut k).unwrap();
        assert!(normalize(r).is_err());
        assert!(rational(&parse("exp(-s*1u)").unwrap(), &mut k).is_err());
    }
}

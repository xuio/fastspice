//! Second derivatives of `ddx()` results.
//!
//! The lowering computes `ddx(e, V(n))` as the first-order AD partial of `e`, a value without
//! derivatives of its own. When such a value reaches a contribution, the Jacobian needs its
//! derivatives, i.e. second derivatives of `e`. This source transformation rewrites the
//! module so that the ordinary lowering produces them:
//!
//! - every column `k` named by a `ddx` probe is a direction;
//! - the tangent `dx/dk` of each real variable `x` that some `ddx(.., k)` argument needs
//!   (backward closure over the assignments, flow-insensitive, limited to variables whose
//!   dependency columns contain `k`) becomes an ordinary module variable `x'dk`, assigned
//!   right before every assignment of `x` from the symbolic forward derivative of the
//!   right-hand side (before, so a right-hand side that reads `x` sees the old `x` and
//!   `x'dk`);
//! - every `ddx(e, probe)` of the analog block becomes the symbolic derivative of `e`
//!   written with those variables (0 for a ground or unknown-less probe).
//!
//! The lowering's forward-mode AD then differentiates the tangent expressions like any other
//! expression, which yields the second derivatives exactly (same rules: a piecewise function
//! takes the branch of its value). The derivative rules follow the lowering's (`math1`,
//! `math2`): `abs` and `min`/`max` pick by the same comparison, `limexp` uses
//! `exp(min(x, LIMEXP_X))`, `floor`/`ceil`/integer expressions have no derivative.
//!
//! Declines (third derivatives or tangents the transform cannot express):
//! `va:ddx_nested` (a `ddx` argument depends on another `ddx` result), `va:ddx_function` (on
//! an analog function call, or a needed variable is an output argument), `va:ddx_ddt` (on
//! `ddt`), `va:ddx_limit` (a tangent would copy a `$limit` call: a second limit site),
//! `va:ddx_syscall` (on another system function), `va:mod_derivative` (`%` with a dependent
//! divisor).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::{
    Access, Cols, NOISE_FNS, Sema, Sym, UNSUPPORTED_OPS, bit, dec, is_math, math_name, prepare,
};
use crate::ast::{self, BinOp, Dir, Expr, ExprKind, Stmt, StmtKind, UnOp};
use crate::ir::{LIMEXP_X, Ty};
use crate::{Loc, VaResult};

/// Name of the tangent variable of `x` in direction `k` (not a Verilog-A identifier, so it
/// cannot clash with a source name).
fn tname(name: &str, k: u32) -> String {
    format!("{name}'d{k}")
}

fn mk(kind: ExprKind, loc: Loc) -> Expr {
    Expr { kind, loc }
}

fn real(x: f64, loc: Loc) -> Expr {
    mk(ExprKind::Real(x), loc)
}

fn bin(op: BinOp, a: Expr, b: Expr) -> Expr {
    let loc = a.loc;
    mk(ExprKind::Binary(op, Box::new(a), Box::new(b)), loc)
}

fn mul(a: Expr, b: Expr) -> Expr {
    bin(BinOp::Mul, a, b)
}

fn div(a: Expr, b: Expr) -> Expr {
    bin(BinOp::Div, a, b)
}

fn neg(a: Expr) -> Expr {
    let loc = a.loc;
    mk(ExprKind::Unary(UnOp::Neg, Box::new(a)), loc)
}

fn call(name: &str, args: Vec<Expr>, loc: Loc) -> Expr {
    mk(
        ExprKind::Call {
            name: name.to_string(),
            args,
        },
        loc,
    )
}

/// `x + y` of two optional tangents (`None` = 0).
fn add(x: Option<Expr>, y: Option<Expr>, sub: bool) -> Option<Expr> {
    match (x, y) {
        (None, None) => None,
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(if sub { neg(y) } else { y }),
        (Some(x), Some(y)) => Some(bin(if sub { BinOp::Sub } else { BinOp::Add }, x, y)),
    }
}

struct Tx<'s, 'a> {
    s: &'s Sema<'a>,
    /// (variable, direction) pairs that get a tangent variable
    need: BTreeSet<(usize, u32)>,
    /// pairs referenced by the tangent expressions built in the current pass
    seen: BTreeSet<(usize, u32)>,
    /// pairs whose tangent cannot be formed, with the reason (a ddx() that needs one stays
    /// as it is and reports that reason)
    bad: BTreeMap<(usize, u32), crate::Decline>,
    /// a pass found a new bad pair
    dirty: bool,
    /// pairs that became bad since [`Tx::close`] last looked (their readers are re-checked)
    newly_bad: Vec<(usize, u32)>,
    /// ddx() calls replaced in the current pass
    replaced: usize,
    /// why the first ddx() call or tangent of the pass could not be formed
    why: Option<crate::Decline>,
    /// right-hand sides of the analog block's assignments per variable, in source order
    /// (for decline messages)
    asg: BTreeMap<usize, Vec<&'s Expr>>,
    /// [`Tx::ddx_origin`] per variable (the Sema does not change between passes)
    origin: RefCell<BTreeMap<usize, String>>,
}

/// Assignments `lhs = rhs` of the analog block, in source order.
fn assigns<'m>(v: &'m [Stmt], out: &mut Vec<(&'m str, &'m Expr)>) {
    for st in v {
        match &st.kind {
            StmtKind::Block { stmts, .. } => assigns(stmts, out),
            StmtKind::Assign { lhs, rhs } => out.push((lhs, rhs)),
            StmtKind::If { then, els, .. } => {
                assigns(std::slice::from_ref(then), out);
                if let Some(e) = els {
                    assigns(std::slice::from_ref(e), out);
                }
            }
            StmtKind::Case { items, .. } => {
                for (_, x) in items {
                    assigns(std::slice::from_ref(x), out);
                }
            }
            StmtKind::For {
                init, step, body, ..
            } => {
                for x in [init, step, body] {
                    assigns(std::slice::from_ref(&**x), out);
                }
            }
            StmtKind::While { body, .. }
            | StmtKind::Repeat { body, .. }
            | StmtKind::Event { body, .. } => assigns(std::slice::from_ref(body), out),
            StmtKind::Contrib { .. } | StmtKind::SysTask { .. } | StmtKind::Empty => {}
        }
    }
}

impl Tx<'_, '_> {
    /// How variable `i` became a ddx() result: the assignment chain back to a ddx() call
    /// (shortest, breadth-first), for the decline message.
    fn ddx_origin(&self, i: usize) -> String {
        if let Some(o) = self.origin.borrow().get(&i) {
            return o.clone();
        }
        let o = self.ddx_origin_uncached(i);
        self.origin.borrow_mut().insert(i, o.clone());
        o
    }

    fn ddx_origin_uncached(&self, i: usize) -> String {
        let mut prev: BTreeMap<usize, usize> = BTreeMap::new();
        let mut q = std::collections::VecDeque::from([i]);
        prev.insert(i, i);
        while let Some(x) = q.pop_front() {
            for &rhs in self.asg.get(&x).into_iter().flatten() {
                let mut ids = Vec::new();
                let mut root = None;
                walk(rhs, &mut |e| match &e.kind {
                    ExprKind::Call { name, args } if name == "ddx" => {
                        if root.is_none() && self.cols(&args[0]).is_ok_and(|c| c != 0) {
                            root = Some(e.loc.line);
                        }
                    }
                    ExprKind::Ident(n) => ids.push(n.as_str()),
                    _ => {}
                });
                if let Some(line) = root {
                    let mut chain = vec![self.s.vars[x].name.clone()];
                    let mut y = x;
                    while prev[&y] != y {
                        y = prev[&y];
                        chain.push(self.s.vars[y].name.clone());
                    }
                    chain.reverse();
                    return format!("{} <- ddx() at line {line}", chain.join(" <- "));
                }
                for n in ids {
                    if let Sym::Var(j) = self.s.lookup(None, n) {
                        if self.s.vars[j].info.ddx && !prev.contains_key(&j) {
                            prev.insert(j, x);
                            q.push_back(j);
                        }
                    }
                }
            }
        }
        format!(
            "{} (through control flow or a function)",
            self.s.vars[i].name
        )
    }
}

fn walk<'e>(e: &'e Expr, f: &mut impl FnMut(&'e Expr)) {
    f(e);
    match &e.kind {
        ExprKind::Call { args, .. } | ExprKind::SysCall { args, .. } => {
            args.iter().for_each(|a| walk(a, f));
        }
        ExprKind::Unary(_, a) => walk(a, f),
        ExprKind::Binary(_, a, b) => {
            walk(a, f);
            walk(b, f);
        }
        ExprKind::Cond(c, a, b) => {
            walk(c, f);
            walk(a, f);
            walk(b, f);
        }
        _ => {}
    }
}

/// Declines after which a `ddx` call stays as it is (a later pass or the lowering decides).
fn fallback(d: &crate::Decline) -> bool {
    d.key.starts_with("va:ddx_") || d.key == "va:mod_derivative"
}

impl Tx<'_, '_> {
    /// Columns an expression may depend on (conservative: a function call depends on the
    /// columns of all its arguments, a `ddx` result on those of its argument).
    fn cols(&self, e: &Expr) -> VaResult<Cols> {
        Ok(match &e.kind {
            ExprKind::Int(_) | ExprKind::Real(_) | ExprKind::Str(_) | ExprKind::PortRef(_) => 0,
            ExprKind::Ident(n) => match self.s.lookup(None, n) {
                Sym::Var(i) => self.s.vars[i].info.cols,
                _ => 0,
            },
            ExprKind::Call { name, args } => {
                if let Some(&k) = self.s.access.get(name) {
                    if k == Access::Pot {
                        let (a, b) = self.s.branch_of(args, e.loc)?;
                        [a, b].into_iter().flatten().fold(0, |c, n| c | bit(n))
                    } else {
                        let (key, _, _) = self.s.br_of(args, e.loc)?;
                        self.s.brs.get(&key).and_then(|b| b.col).map_or(0, bit)
                    }
                } else if name == super::STALE {
                    0
                } else {
                    let n = if name == "ddx" {
                        args.len().min(1)
                    } else {
                        args.len()
                    };
                    let mut c = 0;
                    for a in &args[..n] {
                        c |= self.cols(a)?;
                    }
                    c
                }
            }
            ExprKind::SysCall { args, .. } => {
                let mut c = 0;
                for a in args {
                    c |= self.cols(a)?;
                }
                c
            }
            ExprKind::Unary(_, a) => self.cols(a)?,
            ExprKind::Binary(_, a, b) => self.cols(a)? | self.cols(b)?,
            ExprKind::Cond(c, a, b) => self.cols(c)? | self.cols(a)? | self.cols(b)?,
        })
    }

    fn depends(&self, e: &Expr, k: u32) -> VaResult<bool> {
        Ok(self.cols(e)? & bit(k) != 0)
    }

    /// Copy of a primal expression into a tangent formula.
    fn copy(&mut self, e: &Expr) -> VaResult<Expr> {
        self.r(e, true)
    }

    /// `e` with every `ddx(arg, probe)` replaced by the tangent of `arg`. `copy`: `e` is
    /// copied into a tangent formula, where a `$limit` call would become a second site.
    fn r(&mut self, e: &Expr, copy: bool) -> VaResult<Expr> {
        let loc = e.loc;
        let kind = match &e.kind {
            ExprKind::Int(_)
            | ExprKind::Real(_)
            | ExprKind::Str(_)
            | ExprKind::Ident(_)
            | ExprKind::PortRef(_) => e.kind.clone(),
            ExprKind::Call { name, args } => {
                if self.s.access.contains_key(name) {
                    e.kind.clone()
                } else if name == "ddx" && args.len() == 2 {
                    let Some(k) = self.s.ddx_col(&args[1])? else {
                        self.replaced += 1;
                        return Ok(real(0.0, loc));
                    };
                    let snap = self.seen.clone();
                    return match self.d(&args[0], k) {
                        Ok(t) => {
                            self.replaced += 1;
                            Ok(t.unwrap_or_else(|| real(0.0, loc)))
                        }
                        Err(d) if fallback(&d) => {
                            self.seen = snap;
                            self.why.get_or_insert(d);
                            Ok(e.clone())
                        }
                        Err(d) => Err(d),
                    };
                } else {
                    if let Some(fs) = self.s.funcs.get(name.as_str()) {
                        for (a, &(dir, _)) in args.iter().zip(&fs.args) {
                            if let (Dir::Output | Dir::Inout, ExprKind::Ident(n)) = (dir, &a.kind) {
                                if let Sym::Var(i) = self.s.lookup(None, n) {
                                    // assigned inside the function: no tangent
                                    let ks: Vec<(usize, u32)> =
                                        self.need.range((i, 0)..=(i, u32::MAX)).copied().collect();
                                    for p in ks {
                                        if let std::collections::btree_map::Entry::Vacant(e) =
                                            self.bad.entry(p)
                                        {
                                            self.newly_bad.push(p);
                                            e.insert(dec(
                                                "va:ddx_function",
                                                a.loc,
                                                format!(
                                                    "a ddx() argument needs {n}, an output \
                                                     argument of analog function {name}()"
                                                ),
                                            ));
                                            self.dirty = true;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let mut v = Vec::with_capacity(args.len());
                    for a in args {
                        v.push(self.r(a, copy)?);
                    }
                    ExprKind::Call {
                        name: name.clone(),
                        args: v,
                    }
                }
            }
            ExprKind::SysCall { name, args } => {
                if name == "$limit" {
                    if copy {
                        return Err(dec(
                            "va:ddx_limit",
                            loc,
                            "the tangent of a ddx() argument would copy a $limit call",
                        ));
                    }
                    e.kind.clone()
                } else {
                    let mut v = Vec::with_capacity(args.len());
                    for a in args {
                        v.push(self.r(a, copy)?);
                    }
                    ExprKind::SysCall {
                        name: name.clone(),
                        args: v,
                    }
                }
            }
            ExprKind::Unary(op, a) => ExprKind::Unary(*op, Box::new(self.r(a, copy)?)),
            ExprKind::Binary(op, a, b) => {
                ExprKind::Binary(*op, Box::new(self.r(a, copy)?), Box::new(self.r(b, copy)?))
            }
            ExprKind::Cond(c, a, b) => ExprKind::Cond(
                Box::new(self.r(c, copy)?),
                Box::new(self.r(a, copy)?),
                Box::new(self.r(b, copy)?),
            ),
        };
        Ok(mk(kind, loc))
    }

    /// Tangent of `e` in direction `k` (`None` = 0).
    fn d(&mut self, e: &Expr, k: u32) -> VaResult<Option<Expr>> {
        let loc = e.loc;
        if self.s.ty_of(None, e) != Ty::Real {
            return Ok(None);
        }
        Ok(match &e.kind {
            ExprKind::Int(_) | ExprKind::Real(_) | ExprKind::Str(_) | ExprKind::PortRef(_) => None,
            ExprKind::Ident(n) => match self.s.lookup(None, n) {
                Sym::Var(i) => {
                    let v = &self.s.vars[i];
                    let dep = v.info.cols & bit(k) != 0;
                    if let (true, Some(d)) = (dep, self.bad.get(&(i, k))) {
                        return Err(d.clone());
                    }
                    if dep && v.info.ddx {
                        return Err(dec(
                            "va:ddx_nested",
                            loc,
                            format!(
                                "ddx() argument depends on {n}, a ddx() result (third \
                                 derivatives): {}",
                                self.ddx_origin(i)
                            ),
                        ));
                    }
                    if v.ty == Ty::Real && dep {
                        self.seen.insert((i, k));
                        Some(mk(ExprKind::Ident(tname(&v.name, k)), loc))
                    } else {
                        None
                    }
                }
                _ => None,
            },
            ExprKind::Call { name, args } => {
                if let Some(&acc) = self.s.access.get(name) {
                    if acc == Access::Pot {
                        let (a, b) = self.s.branch_of(args, loc)?;
                        let c = i32::from(a == Some(k)) - i32::from(b == Some(k));
                        if a == b || c == 0 {
                            None
                        } else {
                            Some(real(f64::from(c), loc))
                        }
                    } else {
                        let (key, _, _) = self.s.br_of(args, loc)?;
                        if self.s.brs.get(&key).and_then(|b| b.col) == Some(k) {
                            Some(real(1.0, loc))
                        } else {
                            None
                        }
                    }
                } else if name == "ddt" || name == "ddx" {
                    if let Some(a) = args.first() {
                        if self.depends(a, k)? {
                            return Err(if name == "ddt" {
                                dec("va:ddx_ddt", loc, "ddx() of an expression with ddt()")
                            } else {
                                dec(
                                    "va:ddx_nested",
                                    loc,
                                    "ddx() of a ddx() result (third derivatives)",
                                )
                            });
                        }
                    }
                    None
                } else if NOISE_FNS.contains(&name.as_str())
                    || name == "analysis"
                    || name == super::STALE
                {
                    None
                } else if UNSUPPORTED_OPS.contains(&name.as_str()) {
                    return Err(dec(
                        format!("va:op:{name}"),
                        loc,
                        format!("analog operator {name}() is not supported"),
                    ));
                } else if self.s.funcs.contains_key(name.as_str()) {
                    for a in args {
                        if self.depends(a, k)? {
                            return Err(dec(
                                "va:ddx_function",
                                loc,
                                format!("ddx() argument depends on analog function {name}()"),
                            ));
                        }
                    }
                    None
                } else if is_math(name) {
                    self.dmath(math_name(name), args, k, loc)?
                } else {
                    None
                }
            }
            ExprKind::SysCall { name, args } => {
                if name == "$limit" {
                    match args.first() {
                        Some(a) => self.d(a, k)?,
                        None => None,
                    }
                } else if is_math(name) {
                    self.dmath(math_name(name), args, k, loc)?
                } else {
                    for a in args {
                        if self.depends(a, k)? {
                            return Err(dec(
                                "va:ddx_syscall",
                                loc,
                                format!("ddx() argument depends on {name}()"),
                            ));
                        }
                    }
                    None
                }
            }
            ExprKind::Unary(op, a) => match op {
                UnOp::Neg => self.d(a, k)?.map(neg),
                UnOp::Plus => self.d(a, k)?,
                UnOp::Not | UnOp::BitNot => None,
            },
            ExprKind::Binary(op, a, b) => match op {
                BinOp::Add | BinOp::Sub => {
                    let (x, y) = (self.d(a, k)?, self.d(b, k)?);
                    add(x, y, *op == BinOp::Sub)
                }
                BinOp::Mul => {
                    let (x, y) = (self.d(a, k)?, self.d(b, k)?);
                    let x = match x {
                        Some(x) => Some(mul(x, self.copy(b)?)),
                        None => None,
                    };
                    let y = match y {
                        Some(y) => Some(mul(self.copy(a)?, y)),
                        None => None,
                    };
                    add(x, y, false)
                }
                BinOp::Div => {
                    // d(a/b) = (da - (a/b) db) / b
                    let (x, y) = (self.d(a, k)?, self.d(b, k)?);
                    let y = match y {
                        Some(y) => Some(mul(div(self.copy(a)?, self.copy(b)?), y)),
                        None => None,
                    };
                    match add(x, y, true) {
                        Some(n) => Some(div(n, self.copy(b)?)),
                        None => None,
                    }
                }
                BinOp::Pow => self.dpow(a, b, k)?,
                BinOp::Mod => {
                    if self.d(b, k)?.is_some() {
                        return Err(dec(
                            "va:mod_derivative",
                            loc,
                            "% with an unknown-dependent divisor",
                        ));
                    }
                    self.d(a, k)?
                }
                _ => None,
            },
            ExprKind::Cond(c, a, b) => {
                let (x, y) = (self.d(a, k)?, self.d(b, k)?);
                if x.is_none() && y.is_none() {
                    None
                } else {
                    Some(mk(
                        ExprKind::Cond(
                            Box::new(self.copy(c)?),
                            Box::new(x.unwrap_or_else(|| real(0.0, loc))),
                            Box::new(y.unwrap_or_else(|| real(0.0, loc))),
                        ),
                        loc,
                    ))
                }
            }
        })
    }

    /// `d pow(a, b) = b pow(a, b - 1) da + pow(a, b) ln(a) db` (the lowering's rule).
    fn dpow(&mut self, a: &Expr, b: &Expr, k: u32) -> VaResult<Option<Expr>> {
        let loc = a.loc;
        let (x, y) = (self.d(a, k)?, self.d(b, k)?);
        let x = match x {
            Some(x) => {
                let bm1 = bin(BinOp::Sub, self.copy(b)?, real(1.0, loc));
                let p = call("pow", vec![self.copy(a)?, bm1], loc);
                Some(mul(mul(self.copy(b)?, p), x))
            }
            None => None,
        };
        let y = match y {
            Some(y) => {
                let p = call("pow", vec![self.copy(a)?, self.copy(b)?], loc);
                let l = call("ln", vec![self.copy(a)?], loc);
                Some(mul(mul(p, l), y))
            }
            None => None,
        };
        Ok(add(x, y, false))
    }

    fn dmath(&mut self, name: &str, args: &[Expr], k: u32, loc: Loc) -> VaResult<Option<Expr>> {
        match args {
            [a] => {
                let Some(x) = self.d(a, k)? else {
                    return Ok(None);
                };
                let pa = self.copy(a)?;
                let one = || real(1.0, loc);
                let f = |n: &str, e: Expr| call(n, vec![e], loc);
                Ok(Some(match name {
                    "exp" => mul(f("exp", pa), x),
                    "limexp" => {
                        let m = call("min", vec![pa, real(LIMEXP_X, loc)], loc);
                        mul(f("exp", m), x)
                    }
                    "ln" => div(x, pa),
                    // `log` is the decimal logarithm (LRM 4.3.2)
                    "log" | "log10" => div(x, mul(pa, real(std::f64::consts::LN_10, loc))),
                    "sqrt" => div(x, mul(real(2.0, loc), f("sqrt", pa))),
                    "sin" => mul(f("cos", pa), x),
                    "cos" => mul(neg(f("sin", pa)), x),
                    "tan" | "tanh" => {
                        let t = f(name, pa);
                        let tt = mul(t.clone(), t);
                        let op = if name == "tan" {
                            BinOp::Add
                        } else {
                            BinOp::Sub
                        };
                        mul(bin(op, one(), tt), x)
                    }
                    "asin" | "acos" | "asinh" | "acosh" => {
                        let aa = mul(pa.clone(), pa);
                        let rad = match name {
                            "asin" | "acos" => bin(BinOp::Sub, one(), aa),
                            "asinh" => bin(BinOp::Add, aa, one()),
                            _ => bin(BinOp::Sub, aa, one()),
                        };
                        let q = div(x, f("sqrt", rad));
                        if name == "acos" { neg(q) } else { q }
                    }
                    "atan" | "atanh" => {
                        let aa = mul(pa.clone(), pa);
                        let op = if name == "atan" {
                            BinOp::Add
                        } else {
                            BinOp::Sub
                        };
                        div(x, bin(op, one(), aa))
                    }
                    "sinh" => mul(f("cosh", pa), x),
                    "cosh" => mul(f("sinh", pa), x),
                    "abs" => {
                        let lt = bin(BinOp::Lt, pa, real(0.0, loc));
                        mk(
                            ExprKind::Cond(Box::new(lt), Box::new(neg(x.clone())), Box::new(x)),
                            loc,
                        )
                    }
                    "floor" | "ceil" => return Ok(None),
                    // arity or name errors decline in the lowering
                    _ => return Ok(None),
                }))
            }
            [a, b] => {
                if name == "pow" {
                    return self.dpow(a, b, k);
                }
                let (x, y) = (self.d(a, k)?, self.d(b, k)?);
                if x.is_none() && y.is_none() {
                    return Ok(None);
                }
                let (pa, pb) = (self.copy(a)?, self.copy(b)?);
                Ok(match name {
                    "min" | "max" => {
                        // same decision as the lowering: a if a > b (max) / a < b (min)
                        let op = if name == "max" { BinOp::Gt } else { BinOp::Lt };
                        Some(mk(
                            ExprKind::Cond(
                                Box::new(bin(op, pa, pb)),
                                Box::new(x.unwrap_or_else(|| real(0.0, loc))),
                                Box::new(y.unwrap_or_else(|| real(0.0, loc))),
                            ),
                            loc,
                        ))
                    }
                    "atan2" => {
                        // atan2(y=a, x=b): (b da - a db) / (b^2 + a^2)
                        let den = bin(
                            BinOp::Add,
                            mul(pb.clone(), pb.clone()),
                            mul(pa.clone(), pa.clone()),
                        );
                        let n = add(x.map(|x| mul(pb, x)), y.map(|y| mul(pa, y)), true);
                        n.map(|n| div(n, den))
                    }
                    "hypot" => {
                        let h = call("hypot", vec![pa.clone(), pb.clone()], loc);
                        let n = add(x.map(|x| mul(pa, x)), y.map(|y| mul(pb, y)), false);
                        n.map(|n| div(n, h))
                    }
                    _ => None,
                })
            }
            _ => Ok(None),
        }
    }

    /// Worklist form of the backward closure: adds `seed` and every pair a tangent formula of
    /// a needed pair reads to `need`, forming each new pair's formulas once (per assignment
    /// in source order, as a pass does: the first formula that cannot be formed makes the
    /// pair bad, the pairs read by the formulas before it stay needed). A pair that turns
    /// bad re-checks the pairs whose formulas read it. Same rules as the pass in
    /// [`Tx::stmt`], without rebuilding the whole analog block per round.
    fn close(&mut self, seed: BTreeSet<(usize, u32)>) -> VaResult<()> {
        let mut q: VecDeque<(usize, u32)> = VecDeque::new();
        for p in seed {
            if self.need.insert(p) {
                q.push_back(p);
            }
        }
        // pair -> pairs whose tangent formulas read it
        let mut readers: BTreeMap<(usize, u32), Vec<(usize, u32)>> = BTreeMap::new();
        self.newly_bad.clear();
        while let Some(p) = q.pop_front() {
            if !self.bad.contains_key(&p) {
                let (i, k) = p;
                let rhs: Vec<&Expr> = self.asg.get(&i).cloned().unwrap_or_default();
                self.seen.clear();
                for e in rhs {
                    let snap = self.seen.clone();
                    match self.d(e, k) {
                        Ok(_) => {}
                        Err(d) if fallback(&d) => {
                            self.seen = snap;
                            if let std::collections::btree_map::Entry::Vacant(v) = self.bad.entry(p)
                            {
                                v.insert(d);
                                self.newly_bad.push(p);
                            }
                            break;
                        }
                        Err(d) => return Err(d),
                    }
                }
                for r in std::mem::take(&mut self.seen) {
                    readers.entry(r).or_default().push(p);
                    if self.need.insert(r) {
                        q.push_back(r);
                    }
                }
            }
            for b in std::mem::take(&mut self.newly_bad) {
                if let Some(v) = readers.remove(&b) {
                    q.extend(v);
                }
            }
        }
        Ok(())
    }

    fn stmts(&mut self, v: &[Stmt]) -> VaResult<Vec<Stmt>> {
        v.iter().map(|s| self.stmt(s)).collect()
    }

    fn stmt(&mut self, st: &Stmt) -> VaResult<Stmt> {
        let loc = st.loc;
        let b = |s: Stmt| Box::new(s);
        let kind = match &st.kind {
            StmtKind::Block { name, vars, stmts } => StmtKind::Block {
                name: name.clone(),
                vars: vars.clone(),
                stmts: self.stmts(stmts)?,
            },
            StmtKind::Assign { lhs, rhs } => {
                let mut out = Vec::new();
                if let Sym::Var(i) = self.s.lookup(None, lhs) {
                    let ks: Vec<u32> = self
                        .need
                        .range((i, 0)..=(i, u32::MAX))
                        .map(|&(_, k)| k)
                        .collect();
                    for k in ks {
                        if self.bad.contains_key(&(i, k)) {
                            continue;
                        }
                        let snap = self.seen.clone();
                        let t = match self.d(rhs, k) {
                            Ok(t) => t.unwrap_or_else(|| real(0.0, loc)),
                            Err(d) if fallback(&d) => {
                                self.seen = snap;
                                self.why.get_or_insert(d.clone());
                                self.bad.insert((i, k), d);
                                self.newly_bad.push((i, k));
                                self.dirty = true;
                                continue;
                            }
                            Err(d) => return Err(d),
                        };
                        out.push(Stmt {
                            kind: StmtKind::Assign {
                                lhs: tname(lhs, k),
                                rhs: t,
                            },
                            loc,
                        });
                    }
                }
                let primal = StmtKind::Assign {
                    lhs: lhs.clone(),
                    rhs: self.r(rhs, false)?,
                };
                if out.is_empty() {
                    primal
                } else {
                    out.push(Stmt { kind: primal, loc });
                    StmtKind::Block {
                        name: None,
                        vars: Vec::new(),
                        stmts: out,
                    }
                }
            }
            StmtKind::Contrib { lhs, rhs } => StmtKind::Contrib {
                lhs: lhs.clone(),
                rhs: self.r(rhs, false)?,
            },
            StmtKind::If { cond, then, els } => StmtKind::If {
                cond: self.r(cond, false)?,
                then: b(self.stmt(then)?),
                els: match els {
                    Some(e) => Some(b(self.stmt(e)?)),
                    None => None,
                },
            },
            StmtKind::Case { scrut, items } => {
                let mut v = Vec::with_capacity(items.len());
                for (labels, body) in items {
                    let mut l = Vec::with_capacity(labels.len());
                    for x in labels {
                        l.push(self.r(x, false)?);
                    }
                    v.push((l, self.stmt(body)?));
                }
                StmtKind::Case {
                    scrut: self.r(scrut, false)?,
                    items: v,
                }
            }
            StmtKind::For {
                init,
                cond,
                step,
                body,
            } => StmtKind::For {
                init: b(self.stmt(init)?),
                cond: self.r(cond, false)?,
                step: b(self.stmt(step)?),
                body: b(self.stmt(body)?),
            },
            StmtKind::While { cond, body } => StmtKind::While {
                cond: self.r(cond, false)?,
                body: b(self.stmt(body)?),
            },
            StmtKind::Repeat { count, body } => StmtKind::Repeat {
                count: self.r(count, false)?,
                body: b(self.stmt(body)?),
            },
            StmtKind::Event { name, args, body } => StmtKind::Event {
                name: name.clone(),
                args: args.clone(),
                body: b(self.stmt(body)?),
            },
            StmtKind::SysTask { name, args } => {
                let mut v = Vec::with_capacity(args.len());
                for a in args {
                    v.push(self.r(a, false)?);
                }
                StmtKind::SysTask {
                    name: name.clone(),
                    args: v,
                }
            }
            StmtKind::Empty => StmtKind::Empty,
        };
        Ok(Stmt { kind, loc })
    }
}

/// One pass: the module with tangent variables and the `ddx` calls of the analog block
/// replaced where their tangents can be formed, and the number of replaced calls. A call
/// whose argument depends on a remaining `ddx` result stays; the next pass (on the result,
/// where the replaced calls are ordinary expressions) can form it: n passes give derivatives
/// of order n + 1.
pub(super) fn transform(
    file: &ast::SourceFile,
    m: &ast::Module,
) -> VaResult<(ast::Module, usize, Option<crate::Decline>)> {
    let s = prepare(file, m, true)?;
    let mut list = Vec::new();
    assigns(&m.analog, &mut list);
    let mut asg: BTreeMap<usize, Vec<&Expr>> = BTreeMap::new();
    for (lhs, rhs) in list {
        if let Sym::Var(y) = s.lookup(None, lhs) {
            asg.entry(y).or_default().push(rhs);
        }
    }
    let mut tx = Tx {
        s: &s,
        need: BTreeSet::new(),
        seen: BTreeSet::new(),
        bad: BTreeMap::new(),
        dirty: false,
        newly_bad: Vec::new(),
        replaced: 0,
        why: None,
        asg,
        origin: RefCell::new(BTreeMap::new()),
    };
    // backward closure: a pass records the tangents its formulas read; repeat until no new
    // tangent is needed and no new pair turned bad. The first pass (no tangents yet) only
    // collects the pairs the ddx() calls read; a worklist ([`Tx::close`]) then closes them
    // over the assignments, so the following pass normally confirms the fixpoint. Each
    // further pass would add at least one pair, so there are at most |vars| * |cols| passes.
    let mut first = true;
    let analog = loop {
        tx.seen.clear();
        tx.dirty = false;
        tx.newly_bad.clear();
        tx.replaced = 0;
        tx.why = None;
        let analog = tx.stmts(&m.analog)?;
        let before = tx.need.len();
        let seen = std::mem::take(&mut tx.seen);
        if first {
            first = false;
            tx.close(seen)?;
        } else {
            tx.need.extend(seen);
        }
        if tx.need.len() == before && !tx.dirty {
            break analog;
        }
    };
    let mut m2 = m.clone();
    m2.analog = analog;
    for &(i, k) in tx.need.iter().filter(|p| !tx.bad.contains_key(p)) {
        m2.vars.push(ast::VarDecl {
            ty: ast::Ty::Real,
            name: tname(&s.vars[i].name, k),
            init: None,
            attrs: Vec::new(),
            loc: m.loc,
        });
    }
    Ok((m2, tx.replaced, tx.why))
}

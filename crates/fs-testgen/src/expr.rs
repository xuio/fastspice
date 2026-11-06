//! Random behavioral expressions over the LTspice operator and function set, their
//! LTspice spelling (minimal or full parentheses), and a reference evaluator with LTspice
//! semantics used by the tests.

use crate::num::{Num, NumStyle};
use crate::rng::Rng;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnOp {
    Neg,
    Plus,
    Not,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BinOp {
    OrOr,
    Or,
    Xor,
    AndAnd,
    And,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
    Add,
    Sub,
    Mul,
    Div,
    Pow,
}

impl BinOp {
    pub const ALL: [BinOp; 16] = [
        BinOp::OrOr,
        BinOp::Or,
        BinOp::Xor,
        BinOp::AndAnd,
        BinOp::And,
        BinOp::Lt,
        BinOp::Gt,
        BinOp::Le,
        BinOp::Ge,
        BinOp::Eq,
        BinOp::Ne,
        BinOp::Add,
        BinOp::Sub,
        BinOp::Mul,
        BinOp::Div,
        BinOp::Pow,
    ];

    pub fn text(self) -> &'static str {
        match self {
            BinOp::OrOr => "||",
            BinOp::Or => "|",
            BinOp::Xor => "^",
            BinOp::AndAnd => "&&",
            BinOp::And => "&",
            BinOp::Lt => "<",
            BinOp::Gt => ">",
            BinOp::Le => "<=",
            BinOp::Ge => ">=",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Pow => "**",
        }
    }

    /// Binding power: `|| | ^ && &` (one level, left-associative) <
    /// comparisons < `+ -` < `* /` < `**`.
    pub fn prec(self) -> u8 {
        match self {
            BinOp::OrOr | BinOp::Or | BinOp::Xor | BinOp::AndAnd | BinOp::And => 1,
            BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge | BinOp::Eq | BinOp::Ne => 4,
            BinOp::Add | BinOp::Sub => 5,
            BinOp::Mul | BinOp::Div => 6,
            BinOp::Pow => 7,
        }
    }

    fn is_compare(self) -> bool {
        self.prec() == 4
    }
}

/// LTspice functions without state (stateful `ddt/sdt/idt/delay` and random ones are M2/declined).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Func {
    Abs,
    Acos,
    Acosh,
    Asin,
    Asinh,
    Atan,
    Atan2,
    Atanh,
    Buf,
    Ceil,
    Cos,
    Cosh,
    Exp,
    Floor,
    Hypot,
    If,
    Int,
    Inv,
    Limit,
    Ln,
    Log,
    Log10,
    Max,
    Min,
    Pow,
    Pwr,
    Pwrs,
    Round,
    Sgn,
    Sin,
    Sinh,
    Sqrt,
    Table,
    Tan,
    Tanh,
    U,
    Uramp,
}

impl Func {
    pub const ALL: [Func; 37] = [
        Func::Abs,
        Func::Acos,
        Func::Acosh,
        Func::Asin,
        Func::Asinh,
        Func::Atan,
        Func::Atan2,
        Func::Atanh,
        Func::Buf,
        Func::Ceil,
        Func::Cos,
        Func::Cosh,
        Func::Exp,
        Func::Floor,
        Func::Hypot,
        Func::If,
        Func::Int,
        Func::Inv,
        Func::Limit,
        Func::Ln,
        Func::Log,
        Func::Log10,
        Func::Max,
        Func::Min,
        Func::Pow,
        Func::Pwr,
        Func::Pwrs,
        Func::Round,
        Func::Sgn,
        Func::Sin,
        Func::Sinh,
        Func::Sqrt,
        Func::Table,
        Func::Tan,
        Func::Tanh,
        Func::U,
        Func::Uramp,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Func::Abs => "abs",
            Func::Acos => "acos",
            Func::Acosh => "acosh",
            Func::Asin => "asin",
            Func::Asinh => "asinh",
            Func::Atan => "atan",
            Func::Atan2 => "atan2",
            Func::Atanh => "atanh",
            Func::Buf => "buf",
            Func::Ceil => "ceil",
            Func::Cos => "cos",
            Func::Cosh => "cosh",
            Func::Exp => "exp",
            Func::Floor => "floor",
            Func::Hypot => "hypot",
            Func::If => "if",
            Func::Int => "int",
            Func::Inv => "inv",
            Func::Limit => "limit",
            Func::Ln => "ln",
            Func::Log => "log",
            Func::Log10 => "log10",
            Func::Max => "max",
            Func::Min => "min",
            Func::Pow => "pow",
            Func::Pwr => "pwr",
            Func::Pwrs => "pwrs",
            Func::Round => "round",
            Func::Sgn => "sgn",
            Func::Sin => "sin",
            Func::Sinh => "sinh",
            Func::Sqrt => "sqrt",
            Func::Table => "table",
            Func::Tan => "tan",
            Func::Tanh => "tanh",
            Func::U => "u",
            Func::Uramp => "uramp",
        }
    }

    /// Fixed arity (`table` is variadic: 1 + 2k, handled separately).
    pub fn arity(self) -> usize {
        match self {
            Func::Atan2
            | Func::Hypot
            | Func::Max
            | Func::Min
            | Func::Pow
            | Func::Pwr
            | Func::Pwrs => 2,
            Func::If | Func::Limit => 3,
            Func::Table => 0,
            _ => 1,
        }
    }

    /// Functions with a restricted domain or overflow: guarded unless domain edges are wanted.
    pub fn has_domain_edge(self) -> bool {
        matches!(
            self,
            Func::Acos
                | Func::Acosh
                | Func::Asin
                | Func::Atanh
                | Func::Cosh
                | Func::Exp
                | Func::Ln
                | Func::Log
                | Func::Log10
                | Func::Pow
                | Func::Pwr
                | Func::Pwrs
                | Func::Sinh
                | Func::Sqrt
                | Func::Tan
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Num(Num),
    Pi,
    Time,
    /// `V(a)` or `V(a,b)` by node name.
    V(String, Option<String>),
    /// `I(Vx)`.
    I(String),
    /// A `.param` name.
    Param(String),
    Un(UnOp, Box<Expr>),
    Bin(BinOp, Box<Expr>, Box<Expr>),
    Tern(Box<Expr>, Box<Expr>, Box<Expr>),
    Call(Func, Vec<Expr>),
}

/// Leaves an expression may read.
#[derive(Clone, Debug, Default)]
pub struct Leaves {
    pub nodes: Vec<String>,
    pub vsources: Vec<String>,
    pub params: Vec<String>,
}

/// Which operators the generator may use.
#[derive(Clone, Debug, PartialEq)]
pub struct OpSet {
    pub binops: Vec<BinOp>,
    pub funcs: Vec<Func>,
    pub ternary: bool,
    pub unary_not: bool,
}

impl OpSet {
    /// The full LTspice set.
    /// Everything LTspice 17.2.4 reliably accepts in B sources (probed, tests/decks/probes/expr):
    /// all binary operators except `&&` and `||` ("Grammatical Error") and `!=` (accepted alone,
    /// but `-(pi!=V(a))` is "Unexpected equal sign"), all functions, no ternary (`?:` is an
    /// "unknown token").
    pub fn full() -> OpSet {
        OpSet {
            binops: BinOp::ALL
                .iter()
                .copied()
                .filter(|o| !matches!(o, BinOp::AndAnd | BinOp::OrOr | BinOp::Ne))
                .collect(),
            funcs: Func::ALL.to_vec(),
            ternary: false,
            unary_not: true,
        }
    }

    /// The whole syntax including what LTspice rejects in B sources (`&&`, `||`, `?:`), for
    /// front-end tests (declines with a feature key) and the spelling round-trip.
    pub fn all_syntax() -> OpSet {
        OpSet {
            binops: BinOp::ALL.to_vec(),
            funcs: Func::ALL.to_vec(),
            ternary: true,
            unary_not: true,
        }
    }

    /// Smooth arithmetic only (no decisions): `+ - * /` and smooth functions.
    pub fn smooth() -> OpSet {
        OpSet {
            binops: vec![BinOp::Add, BinOp::Sub, BinOp::Mul, BinOp::Div],
            funcs: vec![
                Func::Sin,
                Func::Cos,
                Func::Tanh,
                Func::Atan,
                Func::Exp,
                Func::Sqrt,
                Func::Hypot,
                Func::Asinh,
            ],
            ternary: false,
            unary_not: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ExprGen<'a> {
    pub ops: &'a OpSet,
    pub leaves: &'a Leaves,
    pub max_depth: u32,
    /// Emit raw domain-restricted functions on unrestricted arguments (sqrt of a node voltage
    /// that crosses 0, x/V(n), ...); otherwise their arguments are guarded.
    pub domain_edges: bool,
}

impl ExprGen<'_> {
    pub fn generate(&self, rng: &mut Rng) -> Expr {
        self.node(rng, 0)
    }

    fn leaf(&self, rng: &mut Rng) -> Expr {
        let l = self.leaves;
        let mut w = [3u32, 1, 1, 6, 2, 1, 1];
        if l.nodes.is_empty() {
            w[3] = 0;
            w[4] = 0;
        }
        if l.nodes.len() < 2 {
            w[4] = 0;
        }
        if l.vsources.is_empty() {
            w[5] = 0;
        }
        if l.params.is_empty() {
            w[6] = 0;
        }
        match rng.weighted(&w) {
            0 => {
                // constants: small integers, decimals and SI values
                match rng.below(3) {
                    0 => Expr::Num(Num::int(rng.int(0, 5))),
                    1 => Expr::Num(Num::new(rng.int(1, 99), -1)),
                    _ => Expr::Num(Num::new(rng.int(1, 999), rng.int(-5, 1) as i32)),
                }
            }
            1 => Expr::Pi,
            2 => {
                // time scaled into a sensible range by the caller's waveform period is not known
                // here; use sin-like constructs through functions instead
                Expr::Time
            }
            3 => Expr::V(rng.pick(&l.nodes).clone(), None),
            4 => {
                let a = rng.below(l.nodes.len());
                let mut b = rng.below(l.nodes.len() - 1);
                if b >= a {
                    b += 1;
                }
                Expr::V(l.nodes[a].clone(), Some(l.nodes[b].clone()))
            }
            5 => Expr::I(rng.pick(&l.vsources).clone()),
            _ => Expr::Param(rng.pick(&l.params).clone()),
        }
    }

    fn node(&self, rng: &mut Rng, depth: u32) -> Expr {
        if depth >= self.max_depth || rng.chance(0.15 + 0.2 * depth as f64) {
            return self.leaf(rng);
        }
        let ops = self.ops;
        let mut w = [
            if ops.binops.is_empty() { 0 } else { 5 },
            if ops.funcs.is_empty() { 0 } else { 5 },
            1,
            if ops.ternary { 1 } else { 0 },
        ];
        if w.iter().all(|&x| x == 0) {
            w[2] = 1;
        }
        match rng.weighted(&w) {
            0 => {
                let op = *rng.pick(&ops.binops);
                let a = self.node(rng, depth + 1);
                let b = self.node(rng, depth + 1);
                self.guard_bin(rng, op, a, b)
            }
            1 => {
                let f = *rng.pick(&ops.funcs);
                self.call(rng, f, depth)
            }
            2 => {
                let u = if ops.unary_not && rng.chance(0.3) {
                    UnOp::Not
                } else if rng.chance(0.1) {
                    UnOp::Plus
                } else {
                    UnOp::Neg
                };
                Expr::Un(u, Box::new(self.node(rng, depth + 1)))
            }
            _ => Expr::Tern(
                Box::new(self.node(rng, depth + 1)),
                Box::new(self.node(rng, depth + 1)),
                Box::new(self.node(rng, depth + 1)),
            ),
        }
    }

    fn guard_bin(&self, rng: &mut Rng, op: BinOp, a: Expr, b: Expr) -> Expr {
        if self.domain_edges {
            return Expr::Bin(op, Box::new(a), Box::new(b));
        }
        match op {
            // x/(|y|+c): never divides by zero
            BinOp::Div => Expr::Bin(op, Box::new(a), Box::new(pos_shift(b, rng))),
            // (|limit(x,±100)|+c)**limit(y,-3,3): finite (no overflow in nested powers), no NaN
            BinOp::Pow => Expr::Bin(
                op,
                Box::new(pos_shift(limit(a, Num::int(-100), Num::int(100)), rng)),
                Box::new(limit(b, Num::int(-3), Num::int(3))),
            ),
            _ => Expr::Bin(op, Box::new(a), Box::new(b)),
        }
    }

    fn call(&self, rng: &mut Rng, f: Func, depth: u32) -> Expr {
        if f == Func::Table {
            let x = self.node(rng, depth + 1);
            let n = rng.int(1, 4);
            let mut args = vec![x];
            let mut xv = rng.int(-5, 0);
            for _ in 0..n {
                args.push(Expr::Num(Num::int(xv)));
                args.push(Expr::Num(Num::new(rng.int(-50, 50), -1)));
                xv += rng.int(1, 3);
            }
            return Expr::Call(f, args);
        }
        let args: Vec<Expr> = (0..f.arity()).map(|_| self.node(rng, depth + 1)).collect();
        if self.domain_edges || !f.has_domain_edge() {
            return Expr::Call(f, args);
        }
        let mut args = args;
        let a0 = args.remove(0);
        let guarded = match f {
            // argument in [-0.99, 0.99] via tanh
            Func::Acos | Func::Asin | Func::Atanh => Expr::Bin(
                BinOp::Mul,
                Box::new(Expr::Num(Num::new(99, -2))),
                Box::new(Expr::Call(Func::Tanh, vec![a0])),
            ),
            // acosh needs >= 1
            Func::Acosh => Expr::Bin(
                BinOp::Add,
                Box::new(pos_shift(a0, rng)),
                Box::new(Expr::Num(Num::int(1))),
            ),
            Func::Ln | Func::Log | Func::Log10 | Func::Sqrt => pos_shift(a0, rng),
            Func::Exp | Func::Cosh | Func::Sinh => limit(a0, Num::int(-20), Num::int(20)),
            Func::Tan => limit(a0, Num::new(-15, -1), Num::new(15, -1)),
            Func::Pow | Func::Pwr | Func::Pwrs => {
                let base = pos_shift(limit(a0, Num::int(-100), Num::int(100)), rng);
                let ex = limit(args.remove(0), Num::int(-3), Num::int(3));
                return Expr::Call(f, vec![base, ex]);
            }
            _ => a0,
        };
        let mut out = vec![guarded];
        out.extend(args);
        Expr::Call(f, out)
    }
}

/// `abs(x) + c` with c in [0.1, 1]: strictly positive.
fn pos_shift(x: Expr, rng: &mut Rng) -> Expr {
    Expr::Bin(
        BinOp::Add,
        Box::new(Expr::Call(Func::Abs, vec![x])),
        Box::new(Expr::Num(Num::new(rng.int(1, 10), -1))),
    )
}

fn limit(x: Expr, lo: Num, hi: Num) -> Expr {
    Expr::Call(Func::Limit, vec![x, Expr::Num(lo), Expr::Num(hi)])
}

/// Spelling options.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spell {
    /// Parenthesize every compound operand (otherwise only where precedence requires it).
    pub full_parens: bool,
    pub num_style: NumStyle,
}

const PREC_TERN: u8 = 0;
const PREC_UNARY: u8 = 8;
const PREC_ATOM: u8 = 9;

fn prec_of(e: &Expr) -> u8 {
    match e {
        Expr::Tern(..) => PREC_TERN,
        Expr::Bin(op, ..) => op.prec(),
        Expr::Un(..) => PREC_UNARY,
        Expr::Num(n) if n.m < 0 => PREC_UNARY,
        _ => PREC_ATOM,
    }
}

impl Expr {
    pub fn text(&self, sp: Spell) -> String {
        let mut s = String::new();
        self.write(&mut s, sp);
        s
    }

    fn write_operand(&self, s: &mut String, sp: Spell, min_prec: u8) {
        let p = prec_of(self);
        let paren = p < min_prec || (sp.full_parens && p < PREC_ATOM);
        if paren {
            s.push('(');
        }
        self.write(s, sp);
        if paren {
            s.push(')');
        }
    }

    fn write(&self, s: &mut String, sp: Spell) {
        match self {
            Expr::Num(n) => s.push_str(&n.text(sp.num_style)),
            Expr::Pi => s.push_str("pi"),
            Expr::Time => s.push_str("time"),
            Expr::V(a, None) => {
                s.push_str("V(");
                s.push_str(a);
                s.push(')');
            }
            Expr::V(a, Some(b)) => {
                s.push_str("V(");
                s.push_str(a);
                s.push(',');
                s.push_str(b);
                s.push(')');
            }
            Expr::I(v) => {
                s.push_str("I(");
                s.push_str(v);
                s.push(')');
            }
            Expr::Param(p) => s.push_str(p),
            Expr::Un(op, x) => {
                s.push_str(match op {
                    UnOp::Neg => "-",
                    UnOp::Plus => "+",
                    UnOp::Not => "!",
                });
                // operand must be an atom or another unary; a negative literal is wrapped so
                // `--x` never appears
                let need = if matches!(**x, Expr::Un(..)) || matches!(**x, Expr::Num(n) if n.m < 0)
                {
                    PREC_ATOM
                } else {
                    PREC_UNARY
                };
                x.write_operand(s, sp, need);
            }
            Expr::Bin(op, a, b) => {
                let p = op.prec();
                let (lmin, rmin) = if *op == BinOp::Pow {
                    // right associative; unary minus binds tighter than ** (-a**2 = (-a)**2)
                    (PREC_UNARY, p)
                } else if op.is_compare() {
                    // non-associative: nested comparisons always parenthesized
                    (p + 1, p + 1)
                } else {
                    (p, p + 1)
                };
                a.write_operand(s, sp, lmin);
                s.push_str(op.text());
                // a unary right operand is parenthesized so `a--b` / `a**-b` never appear
                let rmin = if prec_of(b) == PREC_UNARY {
                    PREC_ATOM
                } else {
                    rmin
                };
                b.write_operand(s, sp, rmin);
            }
            Expr::Tern(c, a, b) => {
                c.write_operand(s, sp, 1);
                s.push('?');
                a.write_operand(s, sp, 1);
                s.push(':');
                b.write_operand(s, sp, PREC_TERN);
            }
            Expr::Call(f, args) => {
                s.push_str(f.name());
                s.push('(');
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        s.push(',');
                    }
                    a.write_operand(s, sp, PREC_TERN);
                }
                s.push(')');
            }
        }
    }

    /// Number of nodes.
    pub fn size(&self) -> usize {
        1 + match self {
            Expr::Un(_, x) => x.size(),
            Expr::Bin(_, a, b) => a.size() + b.size(),
            Expr::Tern(a, b, c) => a.size() + b.size() + c.size(),
            Expr::Call(_, xs) => xs.iter().map(Expr::size).sum(),
            _ => 0,
        }
    }

    /// Visit every node.
    pub fn walk(&self, f: &mut dyn FnMut(&Expr)) {
        f(self);
        match self {
            Expr::Un(_, x) => x.walk(f),
            Expr::Bin(_, a, b) => {
                a.walk(f);
                b.walk(f);
            }
            Expr::Tern(a, b, c) => {
                a.walk(f);
                b.walk(f);
                c.walk(f);
            }
            Expr::Call(_, xs) => xs.iter().for_each(|x| x.walk(f)),
            _ => {}
        }
    }

    /// Reference evaluation with LTspice semantics using std math. For tests of
    /// the generator only (round-trip of the spelling); not a spec implementation.
    pub fn eval(&self, env: &dyn Fn(&Expr) -> f64) -> f64 {
        let t = |x: f64| x > 0.5;
        let b = |x: bool| if x { 1.0 } else { 0.0 };
        match self {
            Expr::Num(n) => n.value(),
            Expr::Pi => std::f64::consts::PI,
            Expr::Time | Expr::V(..) | Expr::I(_) | Expr::Param(_) => env(self),
            Expr::Un(op, x) => {
                let v = x.eval(env);
                match op {
                    UnOp::Neg => -v,
                    UnOp::Plus => v,
                    UnOp::Not => b(!t(v)),
                }
            }
            Expr::Bin(op, x, y) => {
                let (a, c) = (x.eval(env), y.eval(env));
                match op {
                    BinOp::OrOr | BinOp::Or => b(t(a) || t(c)),
                    BinOp::Xor => b(t(a) != t(c)),
                    BinOp::AndAnd | BinOp::And => b(t(a) && t(c)),
                    BinOp::Lt => b(a < c),
                    BinOp::Gt => b(a > c),
                    BinOp::Le => b(a <= c),
                    BinOp::Ge => b(a >= c),
                    BinOp::Eq => b(a == c),
                    BinOp::Ne => b(a != c),
                    BinOp::Add => a + c,
                    BinOp::Sub => a - c,
                    BinOp::Mul => a * c,
                    BinOp::Div => a / c,
                    BinOp::Pow => a.powf(c),
                }
            }
            Expr::Tern(c, x, y) => {
                if t(c.eval(env)) {
                    x.eval(env)
                } else {
                    y.eval(env)
                }
            }
            Expr::Call(f, xs) => {
                let a: Vec<f64> = xs.iter().map(|x| x.eval(env)).collect();
                let sgn = |x: f64| {
                    if x > 0.0 {
                        1.0
                    } else if x < 0.0 {
                        -1.0
                    } else {
                        0.0
                    }
                };
                match f {
                    Func::Abs => a[0].abs(),
                    Func::Acos => a[0].acos(),
                    Func::Acosh => a[0].acosh(),
                    Func::Asin => a[0].asin(),
                    Func::Asinh => a[0].asinh(),
                    Func::Atan => a[0].atan(),
                    Func::Atan2 => a[0].atan2(a[1]),
                    Func::Atanh => a[0].atanh(),
                    Func::Buf => b(t(a[0])),
                    Func::Ceil => a[0].ceil(),
                    Func::Cos => a[0].cos(),
                    Func::Cosh => a[0].cosh(),
                    Func::Exp => a[0].exp(),
                    Func::Floor => a[0].floor(),
                    Func::Hypot => a[0].hypot(a[1]),
                    Func::If => {
                        if t(a[0]) {
                            a[1]
                        } else {
                            a[2]
                        }
                    }
                    Func::Int => a[0].trunc(),
                    Func::Inv => b(!t(a[0])),
                    Func::Limit => {
                        let (lo, hi) = if a[1] < a[2] {
                            (a[1], a[2])
                        } else {
                            (a[2], a[1])
                        };
                        if a[0] < lo {
                            lo
                        } else if a[0] > hi {
                            hi
                        } else {
                            a[0]
                        }
                    }
                    Func::Ln | Func::Log => a[0].ln(),
                    Func::Log10 => a[0].log10(),
                    Func::Max => {
                        if a[0] > a[1] {
                            a[0]
                        } else {
                            a[1]
                        }
                    }
                    Func::Min => {
                        if a[0] < a[1] {
                            a[0]
                        } else {
                            a[1]
                        }
                    }
                    Func::Pow => a[0].powf(a[1]),
                    Func::Pwr => a[0].abs().powf(a[1]),
                    Func::Pwrs => sgn(a[0]) * a[0].abs().powf(a[1]),
                    Func::Round => sgn(a[0]) * (a[0].abs() + 0.5).floor(),
                    Func::Sgn => sgn(a[0]),
                    Func::Sin => a[0].sin(),
                    Func::Sinh => a[0].sinh(),
                    Func::Sqrt => a[0].sqrt(),
                    Func::Table => {
                        let x = a[0];
                        let pts: Vec<(f64, f64)> = a[1..].chunks(2).map(|p| (p[0], p[1])).collect();
                        if x <= pts[0].0 {
                            return pts[0].1;
                        }
                        for w in pts.windows(2) {
                            if x <= w[1].0 {
                                return w[0].1
                                    + (x - w[0].0) * (w[1].1 - w[0].1) / (w[1].0 - w[0].0);
                            }
                        }
                        pts[pts.len() - 1].1
                    }
                    Func::Tan => a[0].tan(),
                    Func::Tanh => a[0].tanh(),
                    Func::U => b(a[0] > 0.0),
                    Func::Uramp => {
                        if a[0] > 0.0 {
                            a[0]
                        } else {
                            0.0
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod parse {
    //! A small parser for the spelling, implementing the spec's operator precedence independently of the
    //! emitter, so the tests check that minimal parentheses keep the tree.
    use super::*;

    pub fn parse(s: &str) -> Expr {
        let toks = lex(s);
        let mut p = P { t: toks, i: 0 };
        let e = p.ternary();
        assert_eq!(p.i, p.t.len(), "trailing tokens in {s}");
        e
    }

    fn lex(s: &str) -> Vec<String> {
        let c: Vec<char> = s.chars().collect();
        let mut out = Vec::new();
        let mut i = 0;
        while i < c.len() {
            let ch = c[i];
            if ch.is_ascii_digit() || ch == '.' {
                let st = i;
                while i < c.len() && (c[i].is_ascii_alphanumeric() || c[i] == '.') {
                    // exponent sign
                    if (c[i] == 'e' || c[i] == 'E')
                        && i + 1 < c.len()
                        && (c[i + 1] == '-' || c[i + 1] == '+')
                        && c[st..i].iter().all(|x| x.is_ascii_digit() || *x == '.')
                    {
                        i += 2;
                        continue;
                    }
                    i += 1;
                }
                out.push(c[st..i].iter().collect());
            } else if ch.is_ascii_alphabetic() || ch == '_' {
                let st = i;
                while i < c.len() && (c[i].is_ascii_alphanumeric() || c[i] == '_') {
                    i += 1;
                }
                out.push(c[st..i].iter().collect());
            } else {
                let two: String = c[i..(i + 2).min(c.len())].iter().collect();
                if ["**", "<=", ">=", "==", "!=", "&&", "||"].contains(&two.as_str()) {
                    out.push(two);
                    i += 2;
                } else {
                    out.push(ch.to_string());
                    i += 1;
                }
            }
        }
        out
    }

    struct P {
        t: Vec<String>,
        i: usize,
    }

    fn binop(s: &str) -> Option<BinOp> {
        BinOp::ALL.iter().copied().find(|o| o.text() == s)
    }

    impl P {
        fn peek(&self) -> Option<&str> {
            self.t.get(self.i).map(|s| s.as_str())
        }
        fn eat(&mut self, s: &str) {
            assert_eq!(self.peek(), Some(s), "at token {}", self.i);
            self.i += 1;
        }
        fn ternary(&mut self) -> Expr {
            let c = self.bin(1);
            if self.peek() == Some("?") {
                self.eat("?");
                let a = self.bin(1);
                self.eat(":");
                let b = self.ternary();
                return Expr::Tern(Box::new(c), Box::new(a), Box::new(b));
            }
            c
        }
        fn bin(&mut self, min: u8) -> Expr {
            let mut lhs = self.unary();
            while let Some(op) = self.peek().and_then(binop) {
                let p = op.prec();
                if p < min {
                    break;
                }
                self.i += 1;
                let next = if op == BinOp::Pow { p } else { p + 1 };
                let rhs = self.bin(next);
                lhs = Expr::Bin(op, Box::new(lhs), Box::new(rhs));
            }
            lhs
        }
        fn unary(&mut self) -> Expr {
            match self.peek() {
                Some("-") => {
                    self.i += 1;
                    Expr::Un(UnOp::Neg, Box::new(self.unary()))
                }
                Some("+") => {
                    self.i += 1;
                    Expr::Un(UnOp::Plus, Box::new(self.unary()))
                }
                Some("!") => {
                    self.i += 1;
                    Expr::Un(UnOp::Not, Box::new(self.unary()))
                }
                _ => self.atom(),
            }
        }
        fn atom(&mut self) -> Expr {
            let tok = self.t[self.i].clone();
            self.i += 1;
            if tok == "(" {
                let e = self.ternary();
                self.eat(")");
                return e;
            }
            let first = tok.chars().next().unwrap();
            if first.is_ascii_digit() || first == '.' {
                return Expr::Num(parse_num(&tok));
            }
            let lower = tok.to_ascii_lowercase();
            match lower.as_str() {
                "pi" => return Expr::Pi,
                "time" => return Expr::Time,
                _ => {}
            }
            if self.peek() != Some("(") {
                return Expr::Param(tok);
            }
            self.eat("(");
            let mut args = Vec::new();
            if self.peek() != Some(")") {
                loop {
                    args.push(self.ternary());
                    if self.peek() == Some(",") {
                        self.i += 1;
                    } else {
                        break;
                    }
                }
            }
            self.eat(")");
            let name_of = |e: &Expr| match e {
                Expr::Param(p) => p.clone(),
                other => panic!("probe argument {other:?}"),
            };
            match lower.as_str() {
                "v" => {
                    let a = name_of(&args[0]);
                    let b = args.get(1).map(name_of);
                    Expr::V(a, b)
                }
                "i" => Expr::I(name_of(&args[0])),
                _ => {
                    let f = Func::ALL
                        .iter()
                        .copied()
                        .find(|f| f.name() == lower)
                        .unwrap_or_else(|| panic!("unknown function {tok}"));
                    Expr::Call(f, args)
                }
            }
        }
    }

    fn parse_num(tok: &str) -> Num {
        let t = tok.to_ascii_lowercase();
        let suffixes = [
            ("f", -15),
            ("p", -12),
            ("n", -9),
            ("u", -6),
            ("m", -3),
            ("k", 3),
            ("g", 9),
            ("t", 12),
        ];
        let (body, scale) = if let Some(b) = t.strip_suffix("meg") {
            (b, 6)
        } else if t.contains('e') {
            (t.as_str(), 0)
        } else {
            suffixes
                .iter()
                .find(|(s, _)| t.ends_with(s))
                .map(|(s, k)| (&t[..t.len() - s.len()], *k))
                .unwrap_or((t.as_str(), 0))
        };
        let (mant, exp) = match body.split_once('e') {
            Some((m, e)) => (m, e.parse::<i32>().unwrap()),
            None => (body, 0),
        };
        let (ip, fp) = mant.split_once('.').unwrap_or((mant, ""));
        let digits = format!("{ip}{fp}");
        Num::new(
            digits.parse::<i64>().unwrap(),
            exp + scale - fp.len() as i32,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaves() -> Leaves {
        Leaves {
            nodes: vec!["n1".into(), "n2".into(), "out".into()],
            vsources: vec!["V1".into()],
            params: vec!["p1".into()],
        }
    }

    #[test]
    fn minimal_parens_round_trip() {
        // The minimal spelling, parsed with the spec's precedence, gives back the same tree,
        // for every style. This is the emitter's correctness argument.
        let ops = OpSet::all_syntax();
        let lv = leaves();
        for edges in [false, true] {
            let g = ExprGen {
                ops: &ops,
                leaves: &lv,
                max_depth: 6,
                domain_edges: edges,
            };
            for seed in 0..3000u64 {
                let mut rng = Rng::new(seed);
                let e = g.generate(&mut rng);
                for full in [false, true] {
                    for st in [NumStyle::Si, NumStyle::Exp, NumStyle::Plain] {
                        let sp = Spell {
                            full_parens: full,
                            num_style: st,
                        };
                        let s = e.text(sp);
                        let back = parse::parse(&s);
                        assert_eq!(back, normalize(&e), "seed {seed}: {s}");
                    }
                }
            }
        }
    }

    /// Unary minus on a literal is spelled as a negative literal by the emitter only through
    /// Num with m < 0; the parser yields Un(Neg, Num). Normalize the tree the same way.
    fn normalize(e: &Expr) -> Expr {
        match e {
            Expr::Num(n) if n.m < 0 => Expr::Un(UnOp::Neg, Box::new(Expr::Num(n.negated()))),
            Expr::Un(o, x) => Expr::Un(*o, Box::new(normalize(x))),
            Expr::Bin(o, a, b) => Expr::Bin(*o, Box::new(normalize(a)), Box::new(normalize(b))),
            Expr::Tern(a, b, c) => Expr::Tern(
                Box::new(normalize(a)),
                Box::new(normalize(b)),
                Box::new(normalize(c)),
            ),
            Expr::Call(f, xs) => Expr::Call(*f, xs.iter().map(normalize).collect()),
            other => other.clone(),
        }
    }

    #[test]
    fn precedence_cases() {
        let sp = Spell {
            full_parens: false,
            num_style: NumStyle::Si,
        };
        let a = || Box::new(Expr::Param("a".into()));
        let two = || Box::new(Expr::Num(Num::int(2)));
        // -a**2 means (-a)**2 in LTspice
        let e = Expr::Bin(BinOp::Pow, Box::new(Expr::Un(UnOp::Neg, a())), two());
        assert_eq!(e.text(sp), "-a**2");
        let e = Expr::Un(UnOp::Neg, Box::new(Expr::Bin(BinOp::Pow, a(), two())));
        assert_eq!(e.text(sp), "-(a**2)");
        let e = Expr::Bin(BinOp::Sub, a(), Box::new(Expr::Bin(BinOp::Sub, a(), two())));
        assert_eq!(e.text(sp), "a-(a-2)");
        let e = Expr::Bin(BinOp::Pow, a(), Box::new(Expr::Bin(BinOp::Pow, a(), two())));
        assert_eq!(e.text(sp), "a**a**2");
        let e = Expr::Bin(BinOp::Sub, a(), Box::new(Expr::Un(UnOp::Neg, a())));
        assert_eq!(e.text(sp), "a-(-a)");
    }

    #[test]
    fn safe_mode_is_finite() {
        // With guards on, random trees evaluated on bounded inputs stay finite (except the
        // decision-free tan/cosh growth which is limited by construction).
        let ops = OpSet::full();
        let lv = leaves();
        let g = ExprGen {
            ops: &ops,
            leaves: &lv,
            max_depth: 4,
            domain_edges: false,
        };
        let mut nonfinite = 0;
        for seed in 0..5000u64 {
            let mut rng = Rng::new(seed);
            let e = g.generate(&mut rng);
            for k in 0..8 {
                let x = -10.0 + 2.5 * k as f64;
                let v = e.eval(&|_| x);
                if !v.is_finite() {
                    if nonfinite == 0 {
                        let sp = Spell {
                            full_parens: false,
                            num_style: NumStyle::Si,
                        };
                        eprintln!("first non-finite: x={x} {}", e.text(sp));
                    }
                    nonfinite += 1;
                }
            }
        }
        assert_eq!(nonfinite, 0, "non-finite evaluations in safe mode");
    }

    #[test]
    fn edge_mode_hits_domain_edges() {
        let ops = OpSet::full();
        let lv = leaves();
        let g = ExprGen {
            ops: &ops,
            leaves: &lv,
            max_depth: 4,
            domain_edges: true,
        };
        let mut nonfinite = 0;
        for seed in 0..2000u64 {
            let mut rng = Rng::new(seed);
            let e = g.generate(&mut rng);
            if !e.eval(&|_| -0.7).is_finite() {
                nonfinite += 1;
            }
        }
        assert!(
            nonfinite > 20,
            "edge mode should reach NaN/inf sometimes ({nonfinite})"
        );
    }
}

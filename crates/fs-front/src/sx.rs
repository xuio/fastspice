//! SIMetrix/SIMPLIS netlist preprocessor (sx dialect).
//!
//! The preprocessor of SIMetrix (SIMPLIS Reference, "Running SIMPLIS / Netlist Preprocessor")
//! runs before the simulator: `.VAR`, `.IF/.ELSE/.ENDIF`, `.WHILE/.ENDWHILE`, `.ERROR`, lines
//! that start with `{`, and braced expressions in netlist lines, evaluated per subcircuit
//! instance with the values passed through `vars:`. Expressions follow the SIMetrix script
//! language (Script Reference 2.3): real and string values, bracketed lists, `&`
//! concatenation, and the script functions the vendor libraries use. The loader
//! ([`crate::library`]) builds the [`Node`] tree of a body; the elaborator runs it with
//! [`Run`] for every instance and elaborates the cards it emits.

use std::collections::{HashMap, HashSet};

use fs_ir::SrcLoc;

use crate::library::{Dialect, ElemCard, ParamDef};

/// A preprocessor value (Script Reference 2.2.2: real or string; 2.3.4: lists).
#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Num(f64),
    Str(String),
    NumVec(Vec<f64>),
    StrVec(Vec<String>),
}

/// Why an expression could not be evaluated.
#[derive(Clone, Debug, PartialEq)]
pub enum Fail {
    /// A name or function the preprocessor does not know (`V(a)`, a `.param` name): in a
    /// netlist line the braced expression is left to the simulator.
    Unknown(String),
    /// A real error (syntax, types, domain): reported.
    Bad(String),
}

impl Fail {
    pub fn msg(&self) -> &str {
        match self {
            Fail::Unknown(m) | Fail::Bad(m) => m,
        }
    }
}

type R<T> = Result<T, Fail>;

fn bad<T>(m: impl Into<String>) -> R<T> {
    Err(Fail::Bad(m.into()))
}

// ------------------------------------------------------------------ number text

/// A real as netlist text: integers below 1e15 without exponent (generated names such as
/// `R{i}` stay `R3`), everything else as the shortest text that reads back to the same
/// value (`5e-1`), so a substituted value is exact.
pub fn num_text(x: f64) -> String {
    if x == x.trunc() && x.abs() < 1e15 {
        if x == 0.0 {
            // -0 prints as 0
            return "0".to_string();
        }
        return format!("{}", x as i64);
    }
    format!("{x:e}")
}

/// Engineering suffixes of SIMetrix (Script Reference 2.2.3), exponent -> suffix.
const ENG: [(i32, &str); 11] = [
    (-18, "a"),
    (-15, "f"),
    (-12, "p"),
    (-9, "n"),
    (-6, "u"),
    (-3, "m"),
    (0, ""),
    (3, "k"),
    (6, "Meg"),
    (9, "G"),
    (12, "T"),
];

/// `x` (> 0) rounded to `digits` significant decimal digits (Rust's exact decimal
/// formatting of the binary value): the digits and the decimal exponent of the first one.
fn sig_digits(x: f64, digits: usize) -> (String, i32) {
    let s = format!("{:.*e}", digits.saturating_sub(1), x);
    let (m, e) = s.split_once('e').expect("exponent");
    (
        m.chars().filter(char::is_ascii_digit).collect(),
        e.parse().expect("exponent"),
    )
}

/// Digits `digs` with the decimal point after `int_len` of them (may be <= 0 or beyond the
/// digits), trailing fraction zeros dropped.
fn positional(digs: &str, int_len: i32) -> String {
    let s = if int_len <= 0 {
        format!("0.{}{digs}", "0".repeat((-int_len) as usize))
    } else {
        let n = int_len as usize;
        if digs.len() <= n {
            format!("{digs}{}", "0".repeat(n - digs.len()))
        } else {
            format!("{}.{}", &digs[..n], &digs[n..])
        }
    };
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

/// `FormatNumber(x, digits, format)` (Function Reference "FormatNumber"): `x` rounded to
/// `digits` significant digits (1..=17); `eng` (default) writes an engineering suffix
/// (a .. T, Script Reference 2.2.3), `noeng` a plain number with `E` when the exponent is
/// outside -5..digits, `%` a percentage. Trailing zeros are dropped (the text is
/// fastspice's choice; the value, which the netlist reads back, is the rounded one).
pub fn format_number(x: f64, digits: f64, fmt: &str) -> R<String> {
    if !x.is_finite() {
        return bad(format!("FormatNumber of a non-finite value {x}"));
    }
    if !(1.0..=17.0).contains(&digits.trunc()) {
        return bad(format!(
            "FormatNumber: {digits} significant digits (1 to 17)"
        ));
    }
    let d = digits.trunc() as usize;
    let fmt = fmt.to_ascii_lowercase();
    let (v, pct) = match fmt.as_str() {
        "%" => (x * 100.0, "%"),
        "eng" | "noeng" => (x, ""),
        other => return bad(format!("FormatNumber: unknown format '{other}'")),
    };
    if v == 0.0 {
        return Ok(format!("0{pct}"));
    }
    let sign = if v < 0.0 { "-" } else { "" };
    let (digs, e) = sig_digits(v.abs(), d);
    let plain = || {
        if e < -5 || e >= d as i32 {
            format!("{sign}{}E{e}{pct}", positional(&digs, 1))
        } else {
            format!("{sign}{}{pct}", positional(&digs, e + 1))
        }
    };
    if fmt != "eng" {
        return Ok(plain());
    }
    // the exponent of the rounded value picks the suffix (999.96 at 4 digits is 1k)
    let e3 = e.div_euclid(3) * 3;
    match ENG.iter().find(|(k, _)| *k == e3) {
        Some((_, suf)) => Ok(format!("{sign}{}{suf}", positional(&digs, e - e3 + 1))),
        None => Ok(plain()),
    }
}

/// Read a real constant with an optional engineering suffix (Script Reference 2.2.3: a f p n u
/// m k Meg G T, not case-sensitive; `M` is milli). Returns the value and the bytes used.
fn read_number(s: &[u8]) -> Option<(f64, usize)> {
    let mut i = 0;
    while i < s.len() && s[i].is_ascii_digit() {
        i += 1;
    }
    if i < s.len() && s[i] == b'.' {
        i += 1;
        while i < s.len() && s[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i == 0 || (i == 1 && s[0] == b'.') {
        return None;
    }
    let mut end = i;
    if i < s.len() && (s[i] == b'e' || s[i] == b'E') {
        let mut j = i + 1;
        if j < s.len() && (s[j] == b'+' || s[j] == b'-') {
            j += 1;
        }
        let k = j;
        while j < s.len() && s[j].is_ascii_digit() {
            j += 1;
        }
        if j > k {
            end = j;
        }
    }
    let base: f64 = std::str::from_utf8(&s[..end]).ok()?.parse().ok()?;
    let rest = &s[end..];
    let low = |n: usize| -> String {
        String::from_utf8_lossy(&rest[..n.min(rest.len())]).to_ascii_lowercase()
    };
    let (mul, used) = if low(3) == "meg" {
        (1e6, 3)
    } else {
        match rest.first().map(|c| c.to_ascii_lowercase()) {
            Some(b'a') => (1e-18, 1),
            Some(b'f') => (1e-15, 1),
            Some(b'p') => (1e-12, 1),
            Some(b'n') => (1e-9, 1),
            Some(b'u') => (1e-6, 1),
            Some(b'm') => (1e-3, 1),
            Some(b'k') => (1e3, 1),
            Some(b'g') => (1e9, 1),
            Some(b't') => (1e12, 1),
            _ => (1.0, 0),
        }
    };
    // the value as the netlist reader computes it: one rounding of the product
    let v = if used == 0 { base } else { base * mul };
    Some((v, end + used))
}

// ------------------------------------------------------------------ expressions

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Str(String),
    Id(String),
    Op(&'static str),
}

fn lex(src: &str) -> R<Vec<Tok>> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let Some((v, n)) = read_number(&b[i..]) else {
                return bad(format!("bad number in {src}"));
            };
            i += n;
            if b.get(i)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
            {
                return bad(format!("bad number in {src}"));
            }
            out.push(Tok::Num(v));
            continue;
        }
        if c == b'\'' {
            // a string; '' is a quote (Script Reference 2.2.3)
            let mut s = String::new();
            let mut j = i + 1;
            loop {
                let Some(&d) = b.get(j) else {
                    return bad(format!("unterminated string in {src}"));
                };
                if d == b'\'' {
                    if b.get(j + 1) == Some(&b'\'') {
                        s.push('\'');
                        j += 2;
                        continue;
                    }
                    j += 1;
                    break;
                }
                let ch = src[j..].chars().next().expect("char");
                s.push(ch);
                j += ch.len_utf8();
            }
            out.push(Tok::Str(s));
            i = j;
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            let mut j = i + 1;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
                j += 1;
            }
            let w = &src[i..j];
            match w.to_ascii_lowercase().as_str() {
                "and" => out.push(Tok::Op("&&")),
                "or" => out.push(Tok::Op("||")),
                "not" => out.push(Tok::Op("!")),
                _ => out.push(Tok::Id(w.to_ascii_lowercase())),
            }
            i = j;
            continue;
        }
        const OPS: [&str; 22] = [
            "&&", "||", "==", "!=", "<>", "<=", ">=", "+", "-", "*", "/", "^", "%", "<", ">", "=",
            "!", "&", "(", ")", "[", "]",
        ];
        let rest = &src[i..];
        if let Some(op) = OPS.iter().find(|o| rest.starts_with(**o)) {
            out.push(Tok::Op(op));
            i += op.len();
            continue;
        }
        if c == b',' {
            out.push(Tok::Op(","));
            i += 1;
            continue;
        }
        return bad(format!("unexpected character '{}' in {src}", c as char));
    }
    Ok(out)
}

#[derive(Clone, Debug)]
enum Ex {
    Num(f64),
    Str(String),
    Var(String),
    List(Vec<Ex>),
    Call(String, Vec<Ex>),
    Un(&'static str, Box<Ex>),
    Bin(&'static str, Box<Ex>, Box<Ex>),
    /// `list[n]`, the first element is 0.
    Index(Box<Ex>, Box<Ex>),
}

/// Precedence climbing over the table of Script Reference 2.3.1 (high to low): `( ) [ ]`,
/// unary `- + NOT !`, `^`, `* / %`, `+ -`, relational, `AND &&`, `OR ||`, `&`. A single `=`
/// is equality (the preprocessor's controls are all conditions).
struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser {
    fn peek_op(&self) -> Option<&'static str> {
        match self.toks.get(self.pos) {
            Some(Tok::Op(o)) => Some(o),
            _ => None,
        }
    }

    fn expect(&mut self, op: &str) -> R<()> {
        if self.peek_op() == Some(op) {
            self.pos += 1;
            Ok(())
        } else {
            bad(format!("expected '{op}'"))
        }
    }

    fn level(op: &str) -> Option<u8> {
        Some(match op {
            "&" => 1,
            "||" => 2,
            "&&" => 3,
            "<" | ">" | "<=" | ">=" | "==" | "=" | "!=" | "<>" => 4,
            "+" | "-" => 5,
            "*" | "/" | "%" => 6,
            "^" => 7,
            _ => return None,
        })
    }

    fn expr(&mut self, min: u8) -> R<Ex> {
        let mut lhs = self.unary()?;
        let mut terms = 0;
        while let Some(op) = self.peek_op() {
            let Some(l) = Self::level(op) else { break };
            if l < min {
                break;
            }
            terms += 1;
            fs_spec::stack::check(terms);
            self.pos += 1;
            // all are left-associative, `^` too: 2^3^2 = 64
            let rhs = self.expr(l + 1)?;
            let op = if op == "=" { "==" } else { op };
            let op = if op == "<>" { "!=" } else { op };
            lhs = Ex::Bin(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> R<Ex> {
        fs_spec::stack::check(0);
        match self.peek_op() {
            Some(op @ ("-" | "+" | "!")) => {
                self.pos += 1;
                // unary binds tighter than `^` in the table
                let e = self.unary()?;
                Ok(Ex::Un(op, Box::new(e)))
            }
            _ => {
                let mut e = self.primary()?;
                let mut terms = 0;
                while self.peek_op() == Some("[") {
                    terms += 1;
                    fs_spec::stack::check(terms);
                    self.pos += 1;
                    let i = self.expr(1)?;
                    self.expect("]")?;
                    e = Ex::Index(Box::new(e), Box::new(i));
                }
                Ok(e)
            }
        }
    }

    fn args(&mut self, close: &str) -> R<Vec<Ex>> {
        let mut v = Vec::new();
        if self.peek_op() == Some(close) {
            self.pos += 1;
            return Ok(v);
        }
        loop {
            v.push(self.expr(1)?);
            match self.peek_op() {
                Some(",") => self.pos += 1,
                Some(o) if o == close => {
                    self.pos += 1;
                    return Ok(v);
                }
                _ => return bad(format!("expected ',' or '{close}'")),
            }
        }
    }

    fn primary(&mut self) -> R<Ex> {
        let Some(t) = self.toks.get(self.pos).cloned() else {
            return bad("unexpected end of expression");
        };
        self.pos += 1;
        match t {
            Tok::Num(v) => Ok(Ex::Num(v)),
            Tok::Str(s) => Ok(Ex::Str(s)),
            Tok::Id(n) => {
                if self.peek_op() == Some("(") {
                    self.pos += 1;
                    let a = self.args(")")?;
                    Ok(Ex::Call(n, a))
                } else {
                    Ok(Ex::Var(n))
                }
            }
            Tok::Op("(") => {
                let e = self.expr(1)?;
                self.expect(")")?;
                Ok(e)
            }
            Tok::Op("[") => {
                let a = self.args("]")?;
                if a.is_empty() {
                    return bad("empty bracketed list");
                }
                Ok(Ex::List(a))
            }
            Tok::Op(o) => bad(format!("unexpected '{o}'")),
        }
    }
}

fn parse(src: &str) -> R<Ex> {
    let toks = lex(src)?;
    if toks.is_empty() {
        return bad("empty expression");
    }
    let mut p = Parser { toks, pos: 0 };
    let e = p.expr(1)?;
    if p.pos != p.toks.len() {
        return bad(format!("unexpected text after the expression in {src}"));
    }
    Ok(e)
}

/// The variables an expression sees: the instance's own (`vars:` and its `.VAR`s; those of the
/// top level only on the top level); option values for `GetOption`.
pub struct Scope<'a> {
    pub local: &'a HashMap<String, Val>,
    pub options: &'a [(String, String)],
}

impl Scope<'_> {
    fn get(&self, name: &str) -> Option<&Val> {
        self.local.get(name)
    }
}

fn to_num(v: &Val, sc: &Scope) -> R<f64> {
    match v {
        Val::Num(x) => Ok(*x),
        // a string where a number is required is evaluated as an expression (2.3.5)
        Val::Str(s) => match eval_str(s, sc)? {
            Val::Num(x) => Ok(x),
            _ => bad(format!("'{s}' is not a number")),
        },
        _ => bad("a list where a number is required"),
    }
}

fn to_str(v: &Val) -> R<String> {
    match v {
        Val::Num(x) => Ok(num_text(*x)),
        Val::Str(s) => Ok(s.clone()),
        _ => bad("a list where a string is required"),
    }
}

fn truth(b: bool) -> Val {
    Val::Num(if b { 1.0 } else { 0.0 })
}

fn eval_str(src: &str, sc: &Scope) -> R<Val> {
    let e = parse(src)?;
    eval(&e, sc)
}

/// Evaluate an expression text (no braces).
pub fn eval_text(src: &str, sc: &Scope) -> R<Val> {
    eval_str(src, sc)
}

/// The truth value of a condition (non-zero real; a string is evaluated, 2.3.5).
pub fn truthy(v: &Val, sc: &Scope) -> R<bool> {
    Ok(to_num(v, sc)? != 0.0)
}

fn eval(e: &Ex, sc: &Scope) -> R<Val> {
    match e {
        Ex::Num(x) => Ok(Val::Num(*x)),
        Ex::Str(s) => Ok(Val::Str(s.clone())),
        Ex::Var(n) => match sc.get(n) {
            Some(v) => Ok(v.clone()),
            None if n == "pi" => Ok(Val::Num(std::f64::consts::PI)),
            None => Err(Fail::Unknown(format!("unknown name {n}"))),
        },
        Ex::List(items) => {
            let vals = items.iter().map(|x| eval(x, sc)).collect::<R<Vec<_>>>()?;
            if vals.iter().all(|v| matches!(v, Val::Num(_))) {
                Ok(Val::NumVec(
                    vals.iter()
                        .map(|v| match v {
                            Val::Num(x) => *x,
                            _ => unreachable!(),
                        })
                        .collect(),
                ))
            } else if vals.iter().all(|v| matches!(v, Val::Str(_))) {
                Ok(Val::StrVec(
                    vals.into_iter().map(|v| to_str(&v)).collect::<R<_>>()?,
                ))
            } else {
                // 2.3.4: all elements of one type
                bad("a bracketed list mixes reals and strings")
            }
        }
        Ex::Index(list, i) => {
            let (list, i) = (eval(list, sc)?, eval(i, sc)?);
            let i = to_num(&i, sc)?;
            let at = Some(i as usize).filter(|n| *n as f64 == i);
            let v = at.and_then(|n| match &list {
                Val::NumVec(v) => v.get(n).copied().map(Val::Num),
                Val::StrVec(v) => v.get(n).cloned().map(Val::Str),
                one => (n == 0).then(|| one.clone()),
            });
            v.ok_or_else(|| Fail::Bad(format!("a list has no element [{}]", num_text(i))))
        }
        Ex::Un(op, x) => {
            let v = eval(x, sc)?;
            let n = to_num(&v, sc)?;
            Ok(match *op {
                "-" => Val::Num(-n),
                "+" => Val::Num(n),
                _ => truth(n == 0.0),
            })
        }
        Ex::Bin(op, a, b) => {
            let (va, vb) = (eval(a, sc)?, eval(b, sc)?);
            match *op {
                "&" => Ok(Val::Str(to_str(&va)? + &to_str(&vb)?)),
                "==" | "!=" => {
                    let eq = match (&va, &vb) {
                        // string comparison is not case-sensitive
                        (Val::Str(x), Val::Str(y)) => x.eq_ignore_ascii_case(y),
                        _ => to_num(&va, sc)? == to_num(&vb, sc)?,
                    };
                    Ok(truth(if *op == "==" { eq } else { !eq }))
                }
                _ => {
                    let (x, y) = (to_num(&va, sc)?, to_num(&vb, sc)?);
                    Ok(match *op {
                        "+" => Val::Num(x + y),
                        "-" => Val::Num(x - y),
                        "*" => Val::Num(x * y),
                        "/" => {
                            if y == 0.0 {
                                return bad("division by zero");
                            }
                            Val::Num(x / y)
                        }
                        "%" => {
                            if y == 0.0 {
                                return bad("remainder by zero");
                            }
                            Val::Num(x % y)
                        }
                        "^" => Val::Num(fs_libm::pow(x, y)),
                        "<" => truth(x < y),
                        ">" => truth(x > y),
                        "<=" => truth(x <= y),
                        ">=" => truth(x >= y),
                        "&&" => truth(x != 0.0 && y != 0.0),
                        "||" => truth(x != 0.0 || y != 0.0),
                        _ => return bad(format!("operator {op}")),
                    })
                }
            }
        }
        Ex::Call(name, args) => call(name, args, sc),
    }
}

fn nargs(name: &str, args: &[Ex], lo: usize, hi: usize) -> R<()> {
    if args.len() < lo || args.len() > hi {
        return bad(format!("{name}: {} arguments", args.len()));
    }
    Ok(())
}

fn real(x: f64, name: &str) -> R<Val> {
    if x.is_finite() {
        Ok(Val::Num(x))
    } else {
        bad(format!("{name}: result out of range"))
    }
}

/// The script functions (Function Reference of the Script Reference); names are not
/// case-sensitive. Unknown functions are [`Fail::Unknown`] (left to the simulator in a netlist
/// line, reported in a control).
fn call(name: &str, args: &[Ex], sc: &Scope) -> R<Val> {
    // ExistVec looks at its argument's text value, not at a variable of that name
    let ev = |i: usize| eval(&args[i], sc);
    match name {
        "formatnumber" => {
            nargs("FormatNumber", args, 2, 3)?;
            let x = to_num(&ev(0)?, sc)?;
            let d = to_num(&ev(1)?, sc)?;
            let f = if args.len() == 3 {
                to_str(&ev(2)?)?
            } else {
                "eng".into()
            };
            Ok(Val::Str(format_number(x, d, &f)?))
        }
        "existvec" => {
            nargs("ExistVec", args, 1, 2)?;
            let n = to_str(&ev(0)?)?.to_ascii_lowercase();
            Ok(truth(sc.get(&n).is_some()))
        }
        "getoption" => {
            nargs("GetOption", args, 1, 1)?;
            let n = to_str(&ev(0)?)?;
            Ok(Val::Str(
                match sc.options.iter().find(|(k, _)| k.eq_ignore_ascii_case(&n)) {
                    None => "FALSE".into(),
                    Some((_, v)) if v.is_empty() => "TRUE".into(),
                    Some((_, v)) => v.clone(),
                },
            ))
        }
        "search" => {
            nargs("Search", args, 2, 3)?;
            let list = ev(0)?;
            let items = ev(1)?;
            let as_strs = |v: &Val| -> R<Vec<String>> {
                Ok(match v {
                    Val::Num(x) => vec![num_text(*x)],
                    Val::Str(s) => vec![s.clone()],
                    Val::NumVec(xs) => xs.iter().map(|x| num_text(*x)).collect(),
                    Val::StrVec(xs) => xs.clone(),
                })
            };
            let idx: Vec<f64> = match (&list, &items) {
                (Val::NumVec(l), Val::Num(x)) => {
                    vec![l.iter().position(|y| y == x).map_or(-1.0, |p| p as f64)]
                }
                (Val::NumVec(l), Val::NumVec(xs)) => xs
                    .iter()
                    .map(|x| l.iter().position(|y| y == x).map_or(-1.0, |p| p as f64))
                    .collect(),
                _ => {
                    let l = as_strs(&list)?;
                    as_strs(&items)?
                        .iter()
                        .map(|x| {
                            l.iter()
                                .position(|y| y.eq_ignore_ascii_case(x))
                                .map_or(-1.0, |p| p as f64)
                        })
                        .collect()
                }
            };
            Ok(if idx.len() == 1 {
                Val::Num(idx[0])
            } else {
                Val::NumVec(idx)
            })
        }
        "vector" => {
            nargs("Vector", args, 1, 1)?;
            let n = to_num(&ev(0)?, sc)?;
            if !((0.0..=1e6).contains(&n) && n == n.trunc()) {
                return bad(format!("Vector({n}): length must be an integer 0 to 1e6"));
            }
            Ok(Val::NumVec((0..n as usize).map(|i| i as f64).collect()))
        }
        "subststring" => {
            nargs("SubstString", args, 3, 4)?;
            let s = to_str(&ev(0)?)?;
            let find = to_str(&ev(1)?)?;
            let rep = to_str(&ev(2)?)?;
            let all = args.len() == 4 && to_str(&ev(3)?)?.eq_ignore_ascii_case("all");
            if find.is_empty() {
                return Ok(Val::Str(s));
            }
            Ok(Val::Str(if all {
                s.replace(&find, &rep)
            } else {
                s.replacen(&find, &rep, 1)
            }))
        }
        "stringlength" => {
            nargs("StringLength", args, 1, 1)?;
            Ok(Val::Num(to_str(&ev(0)?)?.chars().count() as f64))
        }
        "val" => {
            nargs("Val", args, 1, 1)?;
            Ok(Val::Num(to_num(&ev(0)?, sc)?))
        }
        "iff" => {
            nargs("Iff", args, 3, 3)?;
            let c = truthy(&ev(0)?, sc)?;
            let (a, b) = (ev(1)?, ev(2)?);
            if std::mem::discriminant(&a) != std::mem::discriminant(&b) {
                // "the type of arguments 2 and 3 must both be the same"
                return bad("Iff: arguments 2 and 3 have different types");
            }
            Ok(if c { a } else { b })
        }
        "abs" | "sqrt" | "exp" | "ln" | "log10" | "floor" | "ceil" => {
            nargs(name, args, 1, 1)?;
            let x = to_num(&ev(0)?, sc)?;
            let y = match name {
                "abs" => x.abs(),
                "sqrt" if x >= 0.0 => x.sqrt(),
                "exp" => fs_libm::exp(x),
                "ln" if x > 0.0 => fs_libm::log(x),
                "log10" if x > 0.0 => fs_libm::log10(x),
                "floor" => x.floor(),
                "ceil" => x.ceil(),
                _ => return bad(format!("{name}({x}): argument out of range")),
            };
            real(y, name)
        }
        _ => Err(Fail::Unknown(format!("unknown function {name}"))),
    }
}

// ------------------------------------------------------------------ text substitution

/// Byte ranges of the outermost `{...}` groups of a netlist line (quotes inside respected).
pub fn brace_groups(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    let mut quote = false;
    for (i, c) in text.char_indices() {
        if depth > 0 && c == '\'' {
            quote = !quote;
            continue;
        }
        if quote {
            continue;
        }
        match c {
            '{' => {
                if depth == 0 {
                    start = i;
                }
                depth += 1;
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    out.push((start, i + 1));
                }
            }
            _ => {}
        }
    }
    out
}

/// A value as netlist text: a real by [`num_text`], a string as it is (`LOGIC={LOGIC}` reads
/// `LOGIC=POS`); a list is not substituted.
fn subst_text(v: &Val) -> Option<String> {
    match v {
        Val::Num(x) => Some(num_text(*x)),
        Val::Str(s) => Some(s.clone()),
        _ => None,
    }
}

/// Substitute every braced expression of a netlist line that the preprocessor can evaluate;
/// the others (simulator expressions such as `{V(a)*k}`) stay. Real errors are returned with
/// the text of their group.
pub fn substitute(text: &str, sc: &Scope) -> (String, Vec<String>) {
    let groups = brace_groups(text);
    if groups.is_empty() {
        return (text.to_string(), Vec::new());
    }
    let mut out = String::with_capacity(text.len());
    let mut errs = Vec::new();
    let mut last = 0;
    for (a, b) in groups {
        out.push_str(&text[last..a]);
        let inner = &text[a + 1..b - 1];
        match eval_str(inner, sc) {
            Ok(v) => match subst_text(&v) {
                Some(t) => out.push_str(&t),
                None => {
                    errs.push(format!("{{{inner}}}: a list cannot be substituted"));
                    out.push_str(&text[a..b]);
                }
            },
            Err(Fail::Unknown(_)) => out.push_str(&text[a..b]),
            Err(Fail::Bad(m)) => {
                errs.push(format!("{{{inner}}}: {m}"));
                out.push_str(&text[a..b]);
            }
        }
        last = b;
    }
    out.push_str(&text[last..]);
    (out, errs)
}

/// The names an expression may read, in small letters.
pub fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .map(str::to_ascii_lowercase)
}

/// The expression of a control: `{expr}` (braces optional).
pub fn control_expr(rest: &str) -> &str {
    let t = rest.trim();
    match t.strip_prefix('{') {
        Some(inner) if t.ends_with('}') => inner[..inner.len() - 1].trim(),
        _ => t,
    }
}

// ------------------------------------------------------------------ primitives

/// SIMPLIS primitive model types (SIMPLIS Reference, device chapters): piecewise-linear
/// resistors, switches, comparators, the digital gates and flip-flops and the `Q`
/// current-controlled switches. Elements using them are declined by name.
pub fn is_simplis_primitive(ty: &str) -> bool {
    let t = ty.to_ascii_lowercase();
    if matches!(
        t.as_str(),
        "vpwlr"
            | "ipwlr"
            | "pwlr"
            | "pwlc"
            | "pwll"
            | "qpwlc"
            | "vcsw"
            | "icsw"
            | "comp"
            | "digital1"
            | "icqpos"
            | "icqneg"
            | "vcqpos"
            | "vcqneg"
            | "xor"
            | "tff"
            | "multiplier"
            | "4quad_multiplier"
            | "4quad_multiplier_no_limits"
            | "mult_then_div_by_square"
            | "inv"
            | "buf"
            | "dff"
            | "jkff"
            | "srff"
            | "latch"
            | "counter"
            | "dlatch"
            | "srlatch"
    ) {
        return true;
    }
    // `clk_dff`, `clk_tff_sr`, ... and `mult2_div1`, ...
    if t.starts_with("clk_") || t.starts_with("mult") && t.contains("_div") {
        return true;
    }
    // gates with an input count: and2, nor4, xor2, ...
    let stem = t.trim_end_matches(|c: char| c.is_ascii_digit());
    stem.len() < t.len() && matches!(stem, "and" | "nand" | "or" | "nor" | "xor" | "xnor")
}

// ------------------------------------------------------------------ programs

/// One preprocessor item of a body, as the loader built it.
#[derive(Clone, Debug)]
pub enum Node {
    /// A netlist line (element card), braces substituted when it is emitted.
    Card(ElemCard),
    /// `.VAR name = expr`.
    Var {
        name: String,
        expr: String,
        loc: SrcLoc,
    },
    If {
        cond: String,
        loc: SrcLoc,
        then: Vec<Node>,
        els: Vec<Node>,
    },
    While {
        cond: String,
        max: u32,
        loc: SrcLoc,
        body: Vec<Node>,
    },
    /// `.ERROR "message"`: the instance is rejected when the line is reached.
    Error { msg: String, loc: SrcLoc },
    /// A line starting with `{`: preprocessor text output.
    Text { text: String, loc: SrcLoc },
    /// A `.model` card in a block: its index in the library, its type and parameters.
    Model { id: usize, text: String },
    /// One parameter of a `.param` card in a block.
    Param(ParamDef),
}

/// An open block while the loader reads a body.
#[derive(Debug)]
pub enum Frame {
    If {
        cond: String,
        loc: SrcLoc,
        then: Option<Vec<Node>>,
        items: Vec<Node>,
    },
    While {
        cond: String,
        max: u32,
        loc: SrcLoc,
        items: Vec<Node>,
    },
}

/// Most passes of all `.WHILE` loops of one run together; one more is an error.
pub const WHILE_LIMIT: u32 = 1_000_000;

/// A diagnostic of a run: (severity is decided by the caller from the key), key, location, text.
#[derive(Debug, PartialEq)]
pub struct Diag {
    pub key: &'static str,
    pub loc: SrcLoc,
    pub msg: String,
}

/// The names that conditions and `.VAR`s of `nodes` read before anything sets them, in order.
/// Text in quotes and arguments of `ExistVec` are no names.
fn unset(nodes: &[Node], set: &mut HashSet<String>, out: &mut Vec<String>) {
    fn names(e: &Ex, f: &mut impl FnMut(&str)) {
        match e {
            Ex::Num(_) | Ex::Str(_) => {}
            Ex::Var(n) => f(n),
            Ex::List(v) | Ex::Call(_, v) => v.iter().for_each(|x| names(x, f)),
            Ex::Un(_, x) => names(x, f),
            Ex::Bin(_, a, b) | Ex::Index(a, b) => {
                names(a, f);
                names(b, f);
            }
        }
    }
    let read = |text: &str, set: &HashSet<String>, out: &mut Vec<String>| {
        if let Ok(e) = parse(control_expr(text)) {
            names(&e, &mut |n| {
                if n != "pi" && !set.contains(n) && !out.iter().any(|o| o == n) {
                    out.push(n.to_string());
                }
            });
        }
    };
    let mut inner: Vec<&[Node]> = Vec::new();
    for n in nodes {
        match n {
            Node::Var { name, expr, .. } => {
                read(expr, set, out);
                set.insert(name.clone());
            }
            Node::If {
                cond, then, els, ..
            } => {
                read(cond, set, out);
                inner.extend([&then[..], &els[..]]);
            }
            Node::While { cond, body, .. } => {
                read(cond, set, out);
                inner.push(body);
            }
            _ => {}
        }
        for b in inner.drain(..) {
            unset(b, set, out);
        }
    }
}

/// One run of a body for one instance.
pub struct Run<'a> {
    /// The whole program, for messages.
    prog: &'a [Node],
    pub vars: HashMap<String, Val>,
    pub options: &'a [(String, String)],
    pub cards: Vec<ElemCard>,
    /// The `.model` cards of the branches taken: index, text, text as it reads at its place.
    pub models: Vec<(usize, &'a str, String)>,
    /// The parameters of the branches taken, as they read at their place, and all variables there.
    pub params: Vec<(ParamDef, HashMap<String, Val>)>,
    /// Braces of element cards that read a variable and a parameter, and all variables there.
    pub left: Vec<(String, SrcLoc, HashMap<String, Val>)>,
    pub diags: Vec<Diag>,
    /// Passes of all `.WHILE` loops so far.
    passes: u32,
    /// Comment/blank text lines dropped.
    pub texts: u32,
}

impl<'a> Run<'a> {
    pub fn new(
        vars: HashMap<String, Val>,
        options: &'a [(String, String)],
        prog: &'a [Node],
    ) -> Self {
        Run {
            prog,
            vars,
            options,
            cards: Vec::new(),
            models: Vec::new(),
            params: Vec::new(),
            left: Vec::new(),
            diags: Vec::new(),
            passes: 0,
            texts: 0,
        }
    }

    pub fn scope(&self) -> Scope<'_> {
        Scope {
            local: &self.vars,
            options: self.options,
        }
    }

    /// The message of a failed expression. Variables that nothing sets (the schematic of the
    /// original program does) are all named at once, with the way to give them.
    fn why(&self, f: &Fail) -> String {
        let mut names = Vec::new();
        if matches!(f, Fail::Unknown(m) if m.starts_with("unknown name")) {
            unset(
                self.prog,
                &mut self.vars.keys().cloned().collect(),
                &mut names,
            );
        }
        if names.is_empty() {
            return f.msg().to_string();
        }
        format!(
            "{}; the model expects its schematic to set {}: give them on the X line, `vars: {}=...`",
            f.msg(),
            names.join(", "),
            names.join("=... ")
        )
    }

    fn cond(&mut self, cond: &str, loc: SrcLoc) -> Option<bool> {
        let sc = self.scope();
        let r = eval_str(cond, &sc).and_then(|v| truthy(&v, &sc));
        match r {
            Ok(b) => Some(b),
            Err(f) => {
                self.diags.push(Diag {
                    key: "sx:pp:expr",
                    loc,
                    msg: format!("condition {{{cond}}}: {}", self.why(&f)),
                });
                None
            }
        }
    }

    /// Run `nodes`; false after a fatal error (stop).
    pub fn run(&mut self, nodes: &'a [Node]) -> bool {
        for n in nodes {
            match n {
                Node::Card(c) if c.dialect != Dialect::Simetrix => {
                    // a card of another file in this body (an include): not preprocessed
                    self.cards.push(c.clone());
                }
                Node::Card(ElemCard { text, loc, .. })
                | Node::Param(ParamDef { text, loc, .. }) => {
                    let (text, errs) = substitute(text, &self.scope());
                    for m in errs {
                        self.diags.push(Diag {
                            key: "sx:pp:expr",
                            loc: *loc,
                            msg: m,
                        });
                    }
                    match n {
                        Node::Param(p) => {
                            let p = ParamDef { text, ..p.clone() };
                            self.params.push((p, self.vars.clone()))
                        }
                        _ => {
                            // braces that also read a parameter wait for the elaborator
                            for (a, b) in brace_groups(&text) {
                                let left = &text[a..b];
                                if words(left).any(|w| self.vars.contains_key(&w)) {
                                    self.left.push((left.to_string(), *loc, self.vars.clone()));
                                }
                            }
                            self.cards.push(ElemCard {
                                text,
                                loc: *loc,
                                dialect: Dialect::Simetrix,
                            })
                        }
                    }
                }
                Node::Var { name, expr, loc } => {
                    let r = eval_str(control_expr(expr), &self.scope());
                    match r {
                        Ok(v) => {
                            self.vars.insert(name.clone(), v);
                        }
                        Err(f) => {
                            self.diags.push(Diag {
                                key: "sx:pp:expr",
                                loc: *loc,
                                msg: format!(".VAR {name}: {}", self.why(&f)),
                            });
                            return false;
                        }
                    }
                }
                Node::If {
                    cond,
                    loc,
                    then,
                    els,
                } => {
                    let Some(b) = self.cond(cond, *loc) else {
                        return false;
                    };
                    if !self.run(if b { then } else { els }) {
                        return false;
                    }
                }
                Node::While {
                    cond,
                    max,
                    loc,
                    body,
                } => {
                    let mut n = 0u32;
                    loop {
                        let Some(b) = self.cond(cond, *loc) else {
                            return false;
                        };
                        if !b {
                            break;
                        }
                        if n == *max || self.passes == WHILE_LIMIT {
                            self.diags.push(Diag {
                                key: "sx:pp:while-max",
                                loc: *loc,
                                msg: format!(
                                    ".WHILE: the condition is still true after {n} passes, the most allowed here"
                                ),
                            });
                            return false;
                        }
                        n += 1;
                        self.passes += 1;
                        if !self.run(body) {
                            return false;
                        }
                    }
                }
                Node::Model { id, text } => {
                    let now = substitute(text, &self.scope()).0;
                    self.models.push((*id, text, now));
                }
                Node::Error { msg, loc } => {
                    let (m, _) = substitute(msg, &self.scope());
                    self.diags.push(Diag {
                        key: "sx:pp:error",
                        loc: *loc,
                        msg: format!(".ERROR: {}", m.trim().trim_matches('"')),
                    });
                    return false;
                }
                Node::Text { text, loc } => {
                    let (t, errs) = substitute(text, &self.scope());
                    let t = t.trim();
                    if !errs.is_empty() {
                        for m in errs {
                            self.diags.push(Diag {
                                key: "sx:pp:expr",
                                loc: *loc,
                                msg: m,
                            });
                        }
                        return false;
                    }
                    if t.is_empty() || t.starts_with('*') {
                        // a comment or nothing
                        self.texts += 1;
                    } else if t.starts_with(['.', '+', '{', '!', '?']) {
                        // a generated dot card / continuation / nested text: the loader would
                        // have to read it as a card of the body
                        self.diags.push(Diag {
                            key: "sx:pp:textline",
                            loc: *loc,
                            msg: format!(
                                "a preprocessor line that emits a control card is not supported (emits: {})",
                                t.chars().take(80).collect::<String>()
                            ),
                        });
                        return false;
                    } else {
                        // a generated element line
                        self.cards.push(ElemCard {
                            text: t.to_string(),
                            loc: *loc,
                            dialect: Dialect::Simetrix,
                        });
                    }
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(s: &str) -> Val {
        let l = HashMap::from([
            ("type".to_string(), Val::Str("MOS".into())),
            ("level".to_string(), Val::Num(2.0)),
        ]);
        let sc = Scope {
            local: &l,
            options: &[("Opt1".into(), "7".into()), ("Flag".into(), String::new())],
        };
        eval_str(s, &sc).unwrap()
    }

    #[test]
    fn numbers_and_suffixes() {
        assert_eq!(ev("1k"), Val::Num(1000.0));
        assert_eq!(ev("2Meg"), Val::Num(2e6));
        assert_eq!(ev("3M"), Val::Num(3e-3));
        assert_eq!(ev("100m"), Val::Num(0.1));
        assert_eq!(ev("1.5e3"), Val::Num(1500.0));
        assert_eq!(ev("500p"), Val::Num(500e-12));
    }

    #[test]
    fn operators_and_precedence() {
        assert_eq!(ev("3+4*5"), Val::Num(23.0));
        assert_eq!(ev("2^3^2"), Val::Num(64.0));
        assert_eq!(ev("-2^2"), Val::Num(4.0));
        assert_eq!(ev("7 % 3"), Val::Num(1.0));
        assert_eq!(ev("1 < 2 && 2 < 1"), Val::Num(0.0));
        assert_eq!(ev("1 < 2 OR 2 < 1"), Val::Num(1.0));
        assert_eq!(ev("NOT 0"), Val::Num(1.0));
        assert_eq!(ev("!level"), Val::Num(0.0));
        assert_eq!(ev("type == 'mos'"), Val::Num(1.0));
        assert_eq!(ev("type != 'MOS'"), Val::Num(0.0));
        assert_eq!(ev("level = 2"), Val::Num(1.0));
        assert_eq!(ev("'a' & type & 'b'"), Val::Str("aMOSb".into()));
        assert_eq!(ev("'x' & 1 + 2"), Val::Str("x3".into()));
        assert_eq!(ev("'it''s'"), Val::Str("it's".into()));
    }

    #[test]
    fn functions() {
        assert_eq!(ev("FormatNumber(1500, 3)"), Val::Str("1.5k".into()));
        assert_eq!(ev("FormatNumber(0.1234567, 3)"), Val::Str("123m".into()));
        assert_eq!(ev("FormatNumber(2e6, 16)"), Val::Str("2Meg".into()));
        assert_eq!(ev("FormatNumber(999.96, 4)"), Val::Str("1k".into()));
        assert_eq!(
            ev("FormatNumber(-0.25, 2, 'noeng')"),
            Val::Str("-0.25".into())
        );
        assert_eq!(ev("FormatNumber(1.5e-21, 3)"), Val::Str("1.5E-21".into()));
        assert_eq!(ev("ExistVec('LEVEL')"), Val::Num(1.0));
        assert_eq!(ev("ExistVec('nope')"), Val::Num(0.0));
        assert_eq!(ev("GetOption('nope')"), Val::Str("FALSE".into()));
        assert_eq!(ev("GetOption('flag')"), Val::Str("TRUE".into()));
        assert_eq!(ev("Val(GetOption('opt1')) * 2"), Val::Num(14.0));
        assert_eq!(ev("SEARCH(VECTOR(4), level)"), Val::Num(2.0));
        assert_eq!(ev("SEARCH(VECTOR(4), 7)"), Val::Num(-1.0));
        assert_eq!(ev("Search([-1, 1], 1)"), Val::Num(1.0));
        assert_eq!(ev("Search(['a', 'MOS'], type)"), Val::Num(1.0));
        assert_eq!(
            ev("SubstString('a START b START', 'START', 'END')"),
            Val::Str("a END b START".into())
        );
        assert_eq!(
            ev("SubstString('aXa', 'a', 'b', 'all')"),
            Val::Str("bXb".into())
        );
        assert_eq!(ev("StringLength('abc' & ' ')"), Val::Num(4.0));
        assert_eq!(ev("IFF(level > 1, 'YES', 'NO')"), Val::Str("YES".into()));
        assert_eq!(ev("iff(500p>0,1,0)"), Val::Num(1.0));
        assert_eq!(ev("abs(-3)"), Val::Num(3.0));
        assert_eq!(ev("2*PI*3G"), Val::Num(2.0 * std::f64::consts::PI * 3e9));
    }

    #[test]
    fn unknown_and_bad() {
        let l = HashMap::new();
        let sc = Scope {
            local: &l,
            options: &[],
        };
        assert!(matches!(eval_str("V(16,1)", &sc), Err(Fail::Unknown(_))));
        assert!(matches!(eval_str("k*2", &sc), Err(Fail::Unknown(_))));
        assert!(matches!(eval_str("1/0", &sc), Err(Fail::Bad(_))));
        assert!(matches!(eval_str("iff(1, 1, 'a')", &sc), Err(Fail::Bad(_))));
        assert!(matches!(eval_str("[1, 'a']", &sc), Err(Fail::Bad(_))));
        assert!(matches!(eval_str("1 +", &sc), Err(Fail::Bad(_))));
    }

    #[test]
    fn substitution() {
        let l = HashMap::from([
            ("g".to_string(), Val::Num(0.5)),
            ("n".to_string(), Val::Num(3.0)),
            ("logic".to_string(), Val::Str("POS".into())),
        ]);
        let sc = Scope {
            local: &l,
            options: &[],
        };
        let (t, e) = substitute("E1 a b c d {g*2} LOGIC={LOGIC} T {V(a)*g} R{n}", &sc);
        assert!(e.is_empty());
        assert_eq!(t, "E1 a b c d 1 LOGIC=POS T {V(a)*g} R3");
        let (t, _) = substitute("R1 a b {g/3}", &sc);
        let v: f64 = t[7..].parse().unwrap();
        assert_eq!(v, 0.5 / 3.0);
    }

    #[test]
    fn number_text_round_trips() {
        for x in [
            0.1,
            1.0 / 3.0,
            1e-300,
            6.02e23,
            -2.5,
            123456789012345.0,
            1e15,
        ] {
            let t = num_text(x);
            assert_eq!(t.parse::<f64>().unwrap(), x, "{t}");
        }
        assert_eq!(num_text(-0.0), "0");
        assert_eq!(num_text(42.0), "42");
    }
}

//! Expression tokenizer and parser: a port of an earlier Python implementation
//! (validated against LTspice 17.2.4).
//!
//! Binding powers (higher binds tighter): `|| |` 2, `^` 3 (XOR), `&& &` 4, comparisons
//! `== != <> = < > <= >=` 5, `+ -` 6, `* /` 7, `**` 9 (right associative), unary `- + ! ~` 10
//! (so `-a**2 == (-a)**2`), ternary `c ? a : b` below everything; `{}` groups like `()`.
//! Inside expressions an integer followed by whitespace and `.fraction` is one number
//! (`0 .5` = 0.5, probe-verified).

use crate::num::{lt_value, match_number, si_value};

#[derive(Clone, Debug, PartialEq)]
pub enum Ast {
    Num(f64),
    /// A literal whose two LTspice readings differ (`crate::num`): `param` in `.param`/`{}`
    /// context, `netlist` in B-source context (`0.3` = 0.30000000000000004 there).
    Lit {
        param: f64,
        netlist: f64,
    },
    /// A construct whose acceptance depends on the context (probes
    /// `tests/decks/front/parity/syn_*`); the lowering declines it where LTspice does.
    Syn(Syn, Box<Ast>),
    /// Lower-case name.
    Name(String),
    /// `v(a)`, `v(a,b)`, `i(x)`, `vm(...)`...: kind lower-case, arguments with whitespace
    /// removed, case kept (node names are lower-cased by the resolver).
    Probe(String, Vec<String>),
    /// Function call, name lower-case.
    Call(String, Vec<Ast>),
    Un(char, Box<Ast>),
    Bin(BinOp, Box<Ast>, Box<Ast>),
    Tern(Box<Ast>, Box<Ast>, Box<Ast>),
    /// The PSpice assertion `ERROR(cond, "message")` / `STOP(cond, "message")`: the only
    /// place where an expression may hold a string.
    Assert {
        stop: bool,
        cond: Box<Ast>,
        msg: String,
    },
}

impl Ast {
    /// A comparison or a combination of comparisons: its value is true or false.
    fn is_condition(&self) -> bool {
        use BinOp::{And, Eq, Ge, Gt, Le, Lt, Ne, Or, Xor};
        match self {
            Ast::Bin(op, ..) => matches!(op, Eq | Ne | Lt | Le | Gt | Ge | And | Or | Xor),
            Ast::Syn(_, x) => x.is_condition(),
            _ => false,
        }
    }
}

/// Spellings LTspice accepts only in some contexts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Syn {
    /// `&&`
    AndAnd,
    /// `||`
    OrOr,
    /// `!=`
    Ne,
    /// `!=` written directly after a name (`pi!=x`): LTspice reads the name with the `!`.
    NameNe,
    /// a single `=` as equality
    Eq1,
}

impl Syn {
    pub fn key(self) -> &'static str {
        match self {
            Syn::AndAnd => "andand",
            Syn::OrOr => "oror",
            Syn::Ne => "ne",
            Syn::NameNe => "name-ne",
            Syn::Eq1 => "eq",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Or,
    Xor,
    And,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Pow,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExprError(pub String);

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(String),
    Id(String),
    Probe(String, Vec<String>),
    Op(&'static str),
    /// `"..."`, only valid as the message of an assertion ([`Ast::Assert`]).
    Str(String),
}

/// A string outside an assertion.
fn stray_string(src: &str) -> ExprError {
    ExprError(format!("unexpected character '\"' in {src:?}"))
}

/// Probe words: their argument is a node or element name, not an expression. `id ig is ib ic
/// ie` are device terminal currents (`Id(M1)`, `Ic(Q1)`; LTspice probes
/// `tests/decks/front/fe2/expr/dc_*`).
const PROBES: [&str; 18] = [
    "v", "i", "vm", "vdb", "vp", "vr", "vi", "im", "idb", "ip", "ir", "ii", "id", "ig", "is", "ib",
    "ic", "ie",
];

/// Device terminal-current probe words ([`PROBES`]).
pub const TERMINAL_PROBES: [&str; 6] = ["id", "ig", "is", "ib", "ic", "ie"];
const OPS: [&str; 27] = [
    "**", "<=", ">=", "==", "!=", "<>", "&&", "||", "+", "-", "*", "/", "^", "&", "|", "!", "<",
    ">", "=", "(", ")", ",", "{", "}", "?", ":", "~",
];

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '$' | '#')
}

fn tokenize(s: &str) -> Result<Vec<Tok>, ExprError> {
    let mut toks = Vec::new();
    let mut i = 0usize;
    let n = s.len();
    let mut quote_open = false;
    while i < n {
        let c = s[i..].chars().next().expect("in range");
        if c.is_whitespace() {
            i += c.len_utf8();
            continue;
        }
        if c == '\'' {
            // a quoted sub-expression groups like `{}` (LTspice probes fe2/expr/qt_temp,
            // qt_expr: `((16u/50)*'temp')+33u`, `1+'V(a)*2'`)
            toks.push(Tok::Op(if quote_open { ")" } else { "(" }));
            quote_open = !quote_open;
            i += 1;
            continue;
        }
        if c == '"' {
            let body = &s[i + 1..];
            let end = body.find('"').ok_or_else(|| stray_string(s))?;
            toks.push(Tok::Str(body[..end].to_string()));
            i += end + 2;
            continue;
        }
        if c.is_ascii_digit() || c == '.' {
            if let Some((_, end)) = match_number(&s[i..]) {
                let mut text = s[i..i + end].to_string();
                i += end;
                // "0 .5" -> 0.5 when the first part is all digits
                if text.bytes().all(|b| b.is_ascii_digit()) {
                    let rest = &s[i..];
                    let ws = rest.len() - rest.trim_start().len();
                    if ws > 0 {
                        let after = &rest[ws..];
                        if after.starts_with('.')
                            && after[1..].starts_with(|ch: char| ch.is_ascii_digit())
                        {
                            if let Some((_, e2)) = match_number(after) {
                                text.push_str(&after[..e2]);
                                i += ws + e2;
                            }
                        }
                    }
                }
                toks.push(Tok::Num(text));
                continue;
            }
        }
        if is_ident_start(c) {
            let mut j = i;
            for ch in s[i..].chars() {
                if is_ident_char(ch) {
                    j += ch.len_utf8();
                } else {
                    break;
                }
            }
            let word = &s[i..j];
            let mut k = j;
            while k < n && s.as_bytes()[k] == b' ' {
                k += 1;
            }
            let low = word.to_ascii_lowercase();
            if PROBES.contains(&low.as_str()) && k < n && s.as_bytes()[k] == b'(' {
                let mut depth = 0i32;
                let mut m = k;
                let b = s.as_bytes();
                while m < n {
                    if b[m] == b'(' {
                        depth += 1;
                    } else if b[m] == b')' {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    m += 1;
                }
                if m >= n {
                    return Err(ExprError(format!("unbalanced probe in {s:?}")));
                }
                let inner: String = s[k + 1..m].chars().filter(|c| !c.is_whitespace()).collect();
                // split at depth-0 commas only: a `.func` named like a probe word takes
                // expression arguments (`vr(f(a,b),c)`)
                let mut args = vec![];
                let (mut d, mut st) = (0i32, 0usize);
                for (q, c) in inner.char_indices() {
                    match c {
                        '(' => d += 1,
                        ')' => d -= 1,
                        ',' if d == 0 => {
                            args.push(inner[st..q].to_string());
                            st = q + 1;
                        }
                        _ => {}
                    }
                }
                args.push(inner[st..].to_string());
                toks.push(Tok::Probe(low, args));
                i = m + 1;
                continue;
            }
            toks.push(Tok::Id(word.to_string()));
            i = j;
            continue;
        }
        match OPS.iter().find(|op| s[i..].starts_with(*op)) {
            Some(op) => {
                let glued = *op == "!="
                    && i > 0
                    && matches!(toks.last(), Some(Tok::Id(_)))
                    && s[..i].ends_with(is_ident_char);
                toks.push(Tok::Op(if glued { NAME_NE } else { op }));
                i += op.len();
            }
            // `table[x1, y1, x2, y2](x)`, the brackets of this word only
            None if c == '['
                && matches!(toks.last(), Some(Tok::Id(w)) if w.eq_ignore_ascii_case("table")) =>
            {
                toks.push(Tok::Op("["));
                i += 1;
            }
            None if c == ']' && toks.contains(&Tok::Op("[")) => {
                toks.push(Tok::Op("]"));
                i += 1;
            }
            None => return Err(ExprError(format!("unexpected character {c:?} in {s:?}"))),
        }
    }
    Ok(toks)
}

/// Token of a `!=` written directly after an identifier.
const NAME_NE: &str = "!=(name)";

/// Expression syntax of a dialect: which operators exist and how they bind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Syntax {
    /// LTspice: `^` is XOR (low precedence); `**` is power, right-associative and
    /// looser than unary minus (`-2**2` = 4, `2**3**2` = 512).
    #[default]
    Lt,
    /// ngspice 47 (numparam and B sources alike): `^` and `**` are power, left-associative and
    /// tighter than unary minus: `-2^2` = -4, `2^3^2` = 64 (oracle probes
    /// tests/decks/front/ng/ng_expr*).
    Ng,
    /// PSpice files (P10): as LTspice, but `^` is `**`, and both are left-associative:
    /// `-2^2` = 4, `2^3^2` = 64. Between two conditions `^` is the exclusive or.
    Ps,
}

/// Binding power of the LTspice boolean operators `|`, `^`, `&` (one level, below comparisons).
const BOOL_BP: u8 = 2;

/// Binding power of the ngspice power operator: above [`UNARY_BP`].
const NG_POW_BP: u8 = 11;

fn binary(op: &str, syn: Syntax) -> Option<(u8, BinOp)> {
    if syn == Syntax::Ng && (op == "^" || op == "**") {
        return Some((NG_POW_BP, BinOp::Pow));
    }
    if syn == Syntax::Ng && matches!(op, "&&" | "&") {
        // ngspice: `&&` binds tighter than `||` (C precedence)
        return Some((BOOL_BP + 2, BinOp::And));
    }
    if syn == Syntax::Ps && op == "^" {
        return binary("**", syn);
    }
    Some(match op {
        // `|`, `^` and `&` share one level, left-associative: `1|0&0` = 0, `1^1&0` = 0,
        // `1|1^1` = 0 in B sources, `.param` and `.meas` (LTspice 17.2.4 probes
        // tests/decks/front/exprbool)
        "||" | "|" => (BOOL_BP, BinOp::Or),
        "^" => (BOOL_BP, BinOp::Xor),
        // LTspice has no `&&` and no `||`; where they are read (files for SIMetrix), `&&` binds
        // tighter
        "&&" => (BOOL_BP + 1, BinOp::And),
        "&" => (BOOL_BP, BinOp::And),
        "==" | "=" => (5, BinOp::Eq),
        "!=" | "<>" | NAME_NE => (5, BinOp::Ne),
        "<" => (5, BinOp::Lt),
        ">" => (5, BinOp::Gt),
        "<=" => (5, BinOp::Le),
        ">=" => (5, BinOp::Ge),
        "+" => (6, BinOp::Add),
        "-" => (6, BinOp::Sub),
        "*" => (7, BinOp::Mul),
        "/" => (7, BinOp::Div),
        "**" => (9, BinOp::Pow),
        _ => return None,
    })
}

const UNARY_BP: u8 = 10;

struct Parser<'a> {
    toks: Vec<Tok>,
    pos: usize,
    src: &'a str,
    syn: Syntax,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn peek_op(&self, op: &str) -> bool {
        matches!(self.peek(), Some(Tok::Op(o)) if *o == op)
    }

    fn take_op(&mut self, op: &str) -> Result<(), ExprError> {
        if self.peek_op(op) {
            self.pos += 1;
            Ok(())
        } else if matches!(self.peek(), Some(Tok::Str(_))) {
            Err(stray_string(self.src))
        } else {
            Err(ExprError(format!("expected {op:?} in {:?}", self.src)))
        }
    }

    fn expr(&mut self, min_bp: u8) -> Result<Ast, ExprError> {
        fs_spec::stack::check(0);
        let mut left = self.prefix()?;
        let mut terms = 0;
        while let Some(Tok::Op(o)) = self.peek() {
            let op = *o;
            // each one puts what is there a level deeper
            terms += 1;
            fs_spec::stack::check(terms);
            if op == "?" && min_bp <= 1 {
                self.pos += 1;
                let a = self.expr(0)?;
                self.take_op(":")?;
                let b = self.expr(1)?;
                left = Ast::Tern(Box::new(left), Box::new(a), Box::new(b));
                continue;
            }
            let Some((bp, mut bop)) = binary(op, self.syn) else {
                break;
            };
            if bp < min_bp {
                break;
            }
            self.pos += 1;
            // LTspice `**` is right-associative; the others' power is left-associative
            let right_assoc = bop == BinOp::Pow && self.syn == Syntax::Lt;
            let right = self.expr(if right_assoc { bp } else { bp + 1 })?;
            if bop == BinOp::Pow && op == "^" && left.is_condition() && right.is_condition() {
                bop = BinOp::Xor;
            }
            left = Ast::Bin(bop, Box::new(left), Box::new(right));
            let syn = match op {
                "&&" => Some(Syn::AndAnd),
                "||" => Some(Syn::OrOr),
                "!=" => Some(Syn::Ne),
                NAME_NE => Some(Syn::NameNe),
                "=" => Some(Syn::Eq1),
                _ => None,
            };
            if let Some(k) = syn {
                left = Ast::Syn(k, Box::new(left));
            }
        }
        Ok(left)
    }

    /// One call argument; with `pairs`, a parenthesized group `(a, b, ...)` followed by `,` or
    /// `)` contributes its elements.
    fn arg(&mut self, pairs: bool, args: &mut Vec<Ast>) -> Result<(), ExprError> {
        if pairs && self.peek_op("(") {
            let save = self.pos;
            self.pos += 1;
            let mut group = Vec::new();
            let ok = (|| -> Result<bool, ExprError> {
                group.push(self.expr(0)?);
                if !self.peek_op(",") {
                    return Ok(false);
                }
                while self.peek_op(",") {
                    self.pos += 1;
                    group.push(self.expr(0)?);
                }
                if !self.peek_op(")") {
                    return Ok(false);
                }
                self.pos += 1;
                Ok(self.peek_op(",") || self.peek_op(")"))
            })();
            if let Ok(true) = ok {
                args.extend(group);
                return Ok(());
            }
            self.pos = save;
        }
        args.push(self.expr(0)?);
        Ok(())
    }

    fn prefix(&mut self) -> Result<Ast, ExprError> {
        let Some(t) = self.toks.get(self.pos).cloned() else {
            return Err(ExprError(format!("unexpected end of {:?}", self.src)));
        };
        self.pos += 1;
        match t {
            Tok::Num(text) => {
                let p = si_value(&text).ok_or_else(|| ExprError(format!("bad number {text}")))?;
                // ngspice has one number reader for both contexts; LTspice's B-source reader
                // (`lt_value`) is its own
                let n = match self.syn {
                    Syntax::Lt | Syntax::Ps => lt_value(&text).unwrap_or(p),
                    Syntax::Ng => p,
                };
                Ok(if n.to_bits() == p.to_bits() {
                    Ast::Num(p)
                } else {
                    Ast::Lit {
                        param: p,
                        netlist: n,
                    }
                })
            }
            Tok::Probe(k, a) => Ok(Ast::Probe(k, a)),
            Tok::Id(name) => {
                if self.peek_op("(") {
                    self.pos += 1;
                    let mut args = Vec::new();
                    // table()/tbl() points may be written as pairs `(x,y)` (LTspice probe
                    // fe2/expr/tp_b: the same values as the flat list)
                    let low = name.to_ascii_lowercase();
                    let pairs = matches!(low.as_str(), "table" | "tbl");
                    if !self.peek_op(")") {
                        self.arg(pairs, &mut args)?;
                        while self.peek_op(",") {
                            self.pos += 1;
                            if args.len() == 1
                                && matches!(low.as_str(), "error" | "stop")
                                && let Some(Tok::Str(msg)) = self.peek()
                            {
                                let msg = msg.clone();
                                self.pos += 1;
                                self.take_op(")")?;
                                return Ok(Ast::Assert {
                                    stop: low == "stop",
                                    cond: Box::new(args.remove(0)),
                                    msg,
                                });
                            }
                            self.arg(pairs, &mut args)?;
                        }
                    }
                    self.take_op(")")?;
                    Ok(Ast::Call(name.to_ascii_lowercase(), args))
                } else if self.peek_op("[") {
                    // SIMetrix's `table[pairs](x)` (public reference, Using Expressions) is
                    // `table(x, pairs)`
                    let mut args = vec![Ast::Num(0.0)];
                    while args.len() == 1 || self.peek_op(",") {
                        self.pos += 1;
                        args.push(self.expr(0)?);
                    }
                    self.take_op("]")?;
                    self.take_op("(")?;
                    args[0] = self.expr(0)?;
                    self.take_op(")")?;
                    Ok(Ast::Call("table".into(), args))
                } else {
                    Ok(Ast::Name(name.to_ascii_lowercase()))
                }
            }
            Tok::Op("(") => {
                let inner = self.expr(0)?;
                self.take_op(")")?;
                Ok(inner)
            }
            Tok::Op("{") => {
                let inner = self.expr(0)?;
                self.take_op("}")?;
                Ok(inner)
            }
            Tok::Op(op @ ("-" | "+" | "!" | "~")) => {
                let c = if op == "~" {
                    '!'
                } else {
                    op.chars().next().expect("op")
                };
                Ok(Ast::Un(c, Box::new(self.expr(UNARY_BP)?)))
            }
            Tok::Str(_) => Err(stray_string(self.src)),
            Tok::Op(op) => Err(ExprError(format!("unexpected {op:?} in {:?}", self.src))),
        }
    }
}

/// Parse one expression (without surrounding braces).
pub fn parse(src: &str) -> Result<Ast, ExprError> {
    parse_with(src, Syntax::Lt)
}

/// Parse one expression with a dialect's operator syntax.
pub fn parse_with(src: &str, syn: Syntax) -> Result<Ast, ExprError> {
    let toks = tokenize(src)?;
    let mut p = Parser {
        toks,
        pos: 0,
        src,
        syn,
    };
    let node = p.expr(0)?;
    if matches!(p.peek(), Some(Tok::Str(_))) {
        return Err(stray_string(src));
    }
    if p.pos < p.toks.len() {
        return Err(ExprError(format!(
            "trailing tokens after {:?} in {src:?}",
            p.toks[p.pos]
        )));
    }
    Ok(node)
}

impl Ast {
    /// True if the tree mentions a name (for diagnostics and laplace's `has_s`).
    pub fn mentions(&self, name: &str) -> bool {
        match self {
            Ast::Name(n) => n == name,
            Ast::Num(_) | Ast::Lit { .. } | Ast::Probe(..) => false,
            Ast::Syn(_, a) => a.mentions(name),
            Ast::Call(_, a) => a.iter().any(|x| x.mentions(name)),
            Ast::Un(_, a) | Ast::Assert { cond: a, .. } => a.mentions(name),
            Ast::Bin(_, a, b) => a.mentions(name) || b.mentions(name),
            Ast::Tern(c, a, b) => c.mentions(name) || a.mentions(name) || b.mentions(name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(op: BinOp, a: Ast, c: Ast) -> Ast {
        Ast::Bin(op, Box::new(a), Box::new(c))
    }
    fn n(x: &str) -> Ast {
        Ast::Name(x.into())
    }

    #[test]
    fn probes_quotes_pairs() {
        assert_eq!(
            parse("Id(M1)*2").unwrap(),
            b(
                BinOp::Mul,
                Ast::Probe("id".into(), vec!["M1".into()]),
                Ast::Num(2.0)
            )
        );
        assert_eq!(
            parse("Ic( Q1 )").unwrap(),
            Ast::Probe("ic".into(), vec!["Q1".into()])
        );
        // a quoted sub-expression groups like braces
        assert_eq!(parse("2*'temp'").unwrap(), parse("2*(temp)").unwrap());
        assert_eq!(
            parse("((16u/50)*'temp')+33u").unwrap(),
            parse("((16u/50)*(temp))+33u").unwrap()
        );
        // table pairs flatten; elsewhere a parenthesized list stays an error
        assert_eq!(
            parse("TABLE(V(a), (0,0),(1,1), (2, 1.5))").unwrap(),
            parse("table(V(a),0,0,1,1,2,1.5)").unwrap()
        );
        assert_eq!(
            parse("tbl(x,(0),1,2,3)").unwrap(),
            Ast::Call(
                "tbl".into(),
                vec![
                    n("x"),
                    Ast::Num(0.0),
                    Ast::Num(1.0),
                    Ast::Num(2.0),
                    Ast::Num(3.0)
                ]
            )
        );
        assert!(parse("max((0,1),2)").is_err());
    }

    #[test]
    fn precedence() {
        // -a**2 == (-a)**2
        assert_eq!(
            parse("-a**2").unwrap(),
            b(BinOp::Pow, Ast::Un('-', Box::new(n("a"))), Ast::Num(2.0))
        );
        // 2**3**2 = 2**(3**2)
        assert_eq!(
            parse("2**3**2").unwrap(),
            b(
                BinOp::Pow,
                Ast::Num(2.0),
                b(BinOp::Pow, Ast::Num(3.0), Ast::Num(2.0))
            )
        );
        assert_eq!(
            parse("a-b-c").unwrap(),
            b(BinOp::Sub, b(BinOp::Sub, n("a"), n("b")), n("c"))
        );
        assert!(matches!(parse("a>1 ? 2 : 3").unwrap(), Ast::Tern(..)));
        assert_eq!(parse("2 .5").unwrap(), Ast::Num(2.5));
        assert_eq!(
            parse("V( a , b )").unwrap(),
            Ast::Probe("v".into(), vec!["a".into(), "b".into()])
        );
        assert_eq!(parse("{a}").unwrap(), n("a"));
        assert!(parse("a b").is_err());
        assert_eq!(
            parse("1k*2meg/1Gig").unwrap(),
            b(
                BinOp::Div,
                b(BinOp::Mul, Ast::Num(1e3), Ast::Num(2e6)),
                Ast::Num(1e9)
            )
        );
    }
}

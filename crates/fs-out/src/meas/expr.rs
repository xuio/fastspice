//! LTspice expression syntax for `.meas` operands: a port
//! `tokenize` + `Parser` (validated against LTspice 17.2.4).
//!
//! This is fs-out's private parser. It is kept behind this module so it can be swapped for
//! fs-front's expression parser once that lands; the evaluator only sees [`Node`].
//!
//! Precedence (low to high): `|| |` < `^` (XOR) < `&& &` < comparisons <
//! `+ -` < `* /` < `**` (right associative) < unary (`- + ! ~`), so `-a**2 == (-a)**2`.
//! LTspice 17.2.4's `.meas` differs from expr.py (probes `tests/decks/front/parity/syn_m_*`):
//! the expression ends at `?` (no ternary), and `&&`, `||`, `!=` make the measurement FAIL.

use crate::si::{number_prefix, si_value};

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    /// Number literal (value per `si_value`).
    Num(f64),
    /// Identifier: measurement, parameter, `time`, `pi`, ...
    Name(String),
    /// `v(...)`, `i(...)` and the other probe words; text is `word(inner)` with the word lower
    /// case and whitespace removed from `inner`.
    Probe(String),
    Call(String, Vec<Node>),
    /// `-`, `+` or `!`.
    Un(char, Box<Node>),
    Bin(&'static str, Box<Node>, Box<Node>),
    Tern(Box<Node>, Box<Node>, Box<Node>),
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(String),
    Id(String),
    Op(&'static str),
    Probe(String),
}

const OPS: [&str; 27] = [
    "**", "<=", ">=", "==", "!=", "<>", "&&", "||", "+", "-", "*", "/", "^", "&", "|", "!", "<",
    ">", "=", "(", ")", ",", "{", "}", "?", ":", "~",
];
/// Probe functions: node voltages and branch currents with their AC parts, subcircuit pin
/// currents `Ix(u1:a)`, and device terminal currents (`Id/Ig/Is/Ib` of a MOSFET or JFET,
/// `Ic/Ib/Ie` of a BJT, `I8/I7/I6` of an A-device), which name raw columns of the same spelling
/// (LTspice evaluates `.meas tran m MAX Id(x1:M1)`; probe tests/decks/front/subnames/
/// sn_save2: `mag(I7(A1))`, probe devprobe/adp_meas_ac). The terminal currents are in
/// [`is_terminal_probe`].
const PROBES: [&str; 13] = [
    "v", "i", "ix", "vm", "vdb", "vp", "vr", "vi", "im", "idb", "ip", "ir", "ii",
];

/// Whether `f` (lower case) before a bracket is a probe.
pub(crate) fn is_probe(f: &str) -> bool {
    PROBES.contains(&f) || is_terminal_probe(f)
}

/// A device terminal current probe (`Id(M1)`, `Ic(Q1)`, `I7(A1)`, `Ia(O1)`, `I1(W1)`): looked up as
/// the column of that name. All names a column can have ([`fs_ir::term_currents`]).
pub(crate) fn is_terminal_probe(f: &str) -> bool {
    let Some(end) = f.strip_prefix('i') else {
        return false;
    };
    // I1, I2, ... of lines, S-parameter blocks and IBIS parts, I6 to I8 of A-devices
    let number = |n: usize| (1..=fs_ir::MOST_CURRENTS).contains(&n);
    matches!(end, "a" | "b" | "c" | "d" | "e" | "g" | "s")
        || !end.starts_with(['0', '+']) && end.parse().is_ok_and(number)
}

/// `S21(v1)`, `Zin(v1)`: a network parameter of an `.ac`, as `(probe, end)`, with the
/// word `lw` read and the bracket at `s[j..]`. Only a plain name in the brackets: anything else
/// is a call of a deck's own function of that name.
fn net_probe(lw: &str, s: &str, j: usize) -> Option<(String, usize)> {
    fs_ir::output::net_type(lw)?;
    let rest = s[j..].strip_prefix('(')?;
    let close = rest.find(')')?;
    let name = rest[..close].trim();
    let plain = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '$' | '#' | ':');
    (!name.is_empty() && name.chars().all(plain)).then(|| (format!("{lw}({name})"), j + close + 2))
}

/// `loopgain(<names>)` with one to three plain names (the `.loopgain` columns of an
/// `.ac`): a probe. Anything else in the brackets is an expression, i.e. a call of a deck's own
/// `.func loopgain`.
fn is_loopgain_args(inner: &str) -> bool {
    let name = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '$' | '#' | ':'))
    };
    inner.split(',').count() <= 3 && inner.split(',').all(name)
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}
fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '$' | '#')
}
fn is_num_suffix(c: char) -> bool {
    c.is_ascii_alphabetic() || c == 'µ'
}

fn tokenize(s: &str) -> Result<Vec<Tok>, String> {
    let mut toks = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let rest = &s[i..];
        let c = rest.chars().next().expect("non-empty");
        if c.is_whitespace() {
            i += c.len_utf8();
            continue;
        }
        if c.is_ascii_digit() || c == '.' {
            if let Some((nlen, after)) = number_prefix(rest) {
                let suf: usize = after
                    .chars()
                    .take_while(|&c| is_num_suffix(c))
                    .map(char::len_utf8)
                    .sum();
                let mut text = rest[..nlen + suf].to_string();
                i += nlen + suf;
                // LTspice joins an integer and a following ".fraction" across spaces ("0 .5")
                if text.bytes().all(|b| b.is_ascii_digit()) {
                    let tail = &s[i..];
                    let ws: usize = tail
                        .chars()
                        .take_while(|c| c.is_whitespace())
                        .map(char::len_utf8)
                        .sum();
                    let t2 = &tail[ws..];
                    if ws > 0
                        && t2.starts_with('.')
                        && t2[1..].starts_with(|c: char| c.is_ascii_digit())
                    {
                        if let Some((n2, after2)) = number_prefix(t2) {
                            let suf2: usize = after2
                                .chars()
                                .take_while(|&c| is_num_suffix(c))
                                .map(char::len_utf8)
                                .sum();
                            text.push_str(&t2[..n2 + suf2]);
                            i += ws + n2 + suf2;
                        }
                    }
                }
                toks.push(Tok::Num(text));
                continue;
            }
        }
        if is_ident_start(c) {
            let wlen: usize = rest
                .chars()
                .take_while(|&c| is_ident_char(c))
                .map(char::len_utf8)
                .sum();
            let word = &rest[..wlen];
            let mut j = i + wlen;
            while s[j..].starts_with(' ') {
                j += 1;
            }
            let lw = word.to_ascii_lowercase();
            if let Some((probe, end)) = net_probe(&lw, s, j) {
                toks.push(Tok::Probe(probe));
                i = end;
                continue;
            }
            let loopgain = lw == "loopgain";
            if (loopgain || is_probe(&lw)) && s[j..].starts_with('(') {
                let mut depth = 0i32;
                let mut close = None;
                for (off, ch) in s[j..].char_indices() {
                    if ch == '(' {
                        depth += 1;
                    } else if ch == ')' {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(j + off);
                            break;
                        }
                    }
                }
                let Some(close) = close else {
                    return Err(format!("unbalanced probe in {s:?}"));
                };
                let inner: String = s[j + 1..close]
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect();
                if !loopgain || is_loopgain_args(&inner) {
                    toks.push(Tok::Probe(format!("{lw}({inner})")));
                    i = close + 1;
                    continue;
                }
            }
            // `P(u1:r1)`, the power into an element (`.hb`): `:` is in no other word
            if lw == "p"
                && let Some((name, _)) = s[j..].strip_prefix('(').and_then(|r| r.split_once(')'))
                && name.contains(':')
                && (name.trim().chars()).all(|c| is_ident_char(c) || matches!(c, ':' | '§'))
            {
                toks.push(Tok::Id(word.to_string()));
                toks.push(Tok::Op("("));
                toks.push(Tok::Id(name.trim().to_string()));
                toks.push(Tok::Op(")"));
                i = j + name.len() + 2;
                continue;
            }
            toks.push(Tok::Id(word.to_string()));
            i += wlen;
            continue;
        }
        match OPS.iter().find(|op| rest.starts_with(**op)) {
            Some(op) => {
                toks.push(Tok::Op(op));
                i += op.len();
            }
            None => return Err(format!("unexpected character {c:?} in {s:?}")),
        }
    }
    Ok(toks)
}

fn binding_power(op: &str) -> Option<u8> {
    Some(match op {
        // `|`, `^`, `&`: one level, left-associative (LTspice probe exprbool/meas_bool)
        "||" | "|" | "^" | "&&" | "&" => 2,
        "==" | "!=" | "<>" | "=" | "<" | ">" | "<=" | ">=" => 5,
        "+" | "-" => 6,
        "*" | "/" => 7,
        "**" => 9,
        _ => return None,
    })
}
const UNARY_BP: u8 = 10;

struct Parser<'a> {
    toks: Vec<Tok>,
    pos: usize,
    src: &'a str,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }
    fn peek_op(&self, op: &str) -> bool {
        matches!(self.peek(), Some(Tok::Op(o)) if *o == op)
    }
    fn take(&mut self) -> Result<Tok, String> {
        let t = self
            .peek()
            .cloned()
            .ok_or_else(|| format!("unexpected end of {:?}", self.src))?;
        self.pos += 1;
        Ok(t)
    }
    fn expect(&mut self, op: &str) -> Result<(), String> {
        if self.peek_op(op) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!("expected {op:?} in {:?}", self.src))
        }
    }

    fn expr(&mut self, min_bp: u8) -> Result<Node, String> {
        fs_spec::stack::check(0);
        let mut left = self.prefix()?;
        let mut terms = 0;
        while let Some(Tok::Op(op)) = self.peek().cloned() {
            // each one puts what is there a level deeper
            terms += 1;
            fs_spec::stack::check(terms);
            if op == "?" {
                // LTspice's .meas has no ternary: the expression ends at `?` (probes
                // front/parity/syn_m_tern*)
                break;
            }
            let Some(bp) = binding_power(op) else { break };
            if bp < min_bp {
                break;
            }
            self.pos += 1;
            let right = self.expr(if op == "**" { bp } else { bp + 1 })?;
            left = Node::Bin(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn prefix(&mut self) -> Result<Node, String> {
        match self.take()? {
            Tok::Num(t) => si_value(&t)
                .map(Node::Num)
                .ok_or_else(|| format!("bad number {t}")),
            Tok::Probe(t) => Ok(Node::Probe(t)),
            Tok::Id(name) => {
                if self.peek_op("(") {
                    self.pos += 1;
                    let mut args = Vec::new();
                    if !self.peek_op(")") && self.peek().is_some() {
                        args.push(self.expr(0)?);
                        while self.peek_op(",") {
                            self.pos += 1;
                            args.push(self.expr(0)?);
                        }
                    }
                    self.expect(")")?;
                    Ok(Node::Call(name, args))
                } else {
                    Ok(Node::Name(name))
                }
            }
            Tok::Op("(") => {
                let inner = self.expr(0)?;
                self.expect(")")?;
                Ok(inner)
            }
            Tok::Op("{") => {
                let inner = self.expr(0)?;
                self.expect("}")?;
                Ok(inner)
            }
            Tok::Op(op @ ("-" | "+" | "!" | "~")) => {
                let c = match op {
                    "-" => '-',
                    "+" => '+',
                    _ => '!',
                };
                Ok(Node::Un(c, Box::new(self.expr(UNARY_BP)?)))
            }
            Tok::Op(op) => Err(format!("unexpected {op:?} in {:?}", self.src)),
        }
    }
}

/// `f` of any probe text in `n`.
pub fn any_probe(n: &Node, f: &mut dyn FnMut(&str) -> bool) -> bool {
    match n {
        Node::Probe(t) => f(t),
        Node::Num(_) | Node::Name(_) => false,
        Node::Un(_, a) => any_probe(a, f),
        Node::Bin(_, a, b) => any_probe(a, f) || any_probe(b, f),
        Node::Tern(a, b, c) => any_probe(a, f) || any_probe(b, f) || any_probe(c, f),
        Node::Call(_, v) => v.iter().any(|a| any_probe(a, f)),
    }
}

/// Is there a forward trig call (`sin`, `cos`, `tan`) whose argument mentions the axis
/// (`time`, `freq`, `frequency`) or `pi`, i.e. an angle written in radians? (see
/// [`super::MeasSpec::radian_trig_hint`].)
pub fn radian_trig(n: &Node) -> bool {
    fn mentions(n: &Node) -> bool {
        match n {
            Node::Name(s) => matches!(
                s.to_ascii_lowercase().as_str(),
                "time" | "freq" | "frequency" | "pi"
            ),
            Node::Num(_) | Node::Probe(_) => false,
            Node::Call(_, a) => a.iter().any(mentions),
            Node::Un(_, a) => mentions(a),
            Node::Bin(_, a, b) => mentions(a) || mentions(b),
            Node::Tern(a, b, c) => mentions(a) || mentions(b) || mentions(c),
        }
    }
    // `.../pi` in the argument: already converted to degrees (`x*180/pi`)
    fn converts(n: &Node) -> bool {
        match n {
            Node::Bin("/", _, b) if matches!(&**b, Node::Name(s) if s.eq_ignore_ascii_case("pi")) => {
                true
            }
            Node::Num(_) | Node::Name(_) | Node::Probe(_) => false,
            Node::Call(_, a) => a.iter().any(converts),
            Node::Un(_, a) => converts(a),
            Node::Bin(_, a, b) => converts(a) || converts(b),
            Node::Tern(a, b, c) => converts(a) || converts(b) || converts(c),
        }
    }
    match n {
        Node::Call(f, a) => {
            (matches!(f.to_ascii_lowercase().as_str(), "sin" | "cos" | "tan")
                && a.iter().any(|x| mentions(x) && !converts(x)))
                || a.iter().any(radian_trig)
        }
        Node::Num(_) | Node::Name(_) | Node::Probe(_) => false,
        Node::Un(_, a) => radian_trig(a),
        Node::Bin(_, a, b) => radian_trig(a) || radian_trig(b),
        Node::Tern(a, b, c) => radian_trig(a) || radian_trig(b) || radian_trig(c),
    }
}

/// Parse one LTspice expression (without surrounding braces, though braces are accepted).
/// Prefix of a [`parse`] error that LTspice reports as a FAILed measurement.
pub const LT_FAIL: &str = "ltspice-fail: ";

pub fn parse(src: &str) -> Result<Node, String> {
    let toks = tokenize(src)?;
    // LTspice's .meas FAILs on && || != (probes front/parity/syn_m_*)
    if let Some(op) = toks.iter().find_map(|t| match t {
        Tok::Op(o @ ("&&" | "||" | "!=")) => Some(*o),
        _ => None,
    }) {
        return Err(format!("{LT_FAIL}{op} in a .meas expression"));
    }
    let mut p = Parser { toks, pos: 0, src };
    let n = p.expr(0)?;
    if let Some(t) = p.peek() {
        // `?` ends the expression (no ternary in LTspice's .meas)
        if *t != Tok::Op("?") {
            return Err(format!("trailing tokens after {t:?} in {src:?}"));
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(op: &'static str, l: Node, r: Node) -> Node {
        Node::Bin(op, Box::new(l), Box::new(r))
    }
    fn n(x: f64) -> Node {
        Node::Num(x)
    }

    /// `.loopgain` columns are probes; a call of a deck's own `.func loopgain` stays a call.
    #[test]
    fn loopgain_probe() {
        for (e, p) in [
            ("LoopGain(Vp)", "loopgain(Vp)"),
            ("loopgain( v1, v2 ,dm )", "loopgain(v1,v2,dm)"),
            ("loopgain(x1.v3)", "loopgain(x1.v3)"),
        ] {
            assert_eq!(parse(e).unwrap(), Node::Probe(p.into()), "{e}");
        }
        assert!(matches!(parse("loopgain(V(a))").unwrap(), Node::Call(..)));
        assert_eq!(parse("loopgain").unwrap(), Node::Name("loopgain".into()));
    }

    #[test]
    fn precedence() {
        // unary minus binds tighter than **
        assert_eq!(
            parse("-a**2").unwrap(),
            b(
                "**",
                Node::Un('-', Box::new(Node::Name("a".into()))),
                n(2.0)
            )
        );
        // ** right associative
        assert_eq!(
            parse("2**3**2").unwrap(),
            b("**", n(2.0), b("**", n(3.0), n(2.0)))
        );
        // ^ is XOR, same level as & and |, left-associative
        assert_eq!(
            parse("1^0&1").unwrap(),
            b("&", b("^", n(1.0), n(0.0)), n(1.0))
        );
        assert_eq!(
            parse("1|0&0").unwrap(),
            b("&", b("|", n(1.0), n(0.0)), n(0.0))
        );
        // LTspice's .meas ends the expression at `?` (probe front/parity/syn_m_tern_prec)
        assert_eq!(
            parse("1+2*3>4?5:6").unwrap(),
            b(">", b("+", n(1.0), b("*", n(2.0), n(3.0))), n(4.0))
        );
        // && || != FAIL (probes syn_m_andand, syn_m_oror, syn_m_ne_*)
        for e in ["1&&1", "0||1", "pi!=3", "2 != 3"] {
            assert!(parse(e).unwrap_err().starts_with(LT_FAIL), "{e}");
        }
    }

    #[test]
    fn probes_and_numbers() {
        assert_eq!(
            parse("V( out , ref )").unwrap(),
            Node::Probe("v(out,ref)".into())
        );
        assert_eq!(
            parse("I(L1)*2").unwrap(),
            b("*", Node::Probe("i(L1)".into()), n(2.0))
        );
        assert_eq!(parse("0 .5").unwrap(), n(0.5));
        assert_eq!(
            parse("2 .5*x").unwrap(),
            b("*", n(2.5), Node::Name("x".into()))
        );
        assert_eq!(parse("1.2345m").unwrap(), n(1.2345 * 1e-3));
        assert_eq!(
            parse("{TSW-1.1u}").unwrap(),
            b("-", Node::Name("TSW".into()), n(1.1 * 1e-6))
        );
        assert_eq!(
            parse("mag(V(out))").unwrap(),
            Node::Call("mag".into(), vec![Node::Probe("v(out)".into())])
        );
        // The current of every terminal and port
        for name in ["Ia(o1)", "Id(o1)", "I1(x1)", "I12(w1)", "I10000(x1)"] {
            let column = name.to_lowercase();
            assert_eq!(parse(name).unwrap(), Node::Probe(column), "{name}");
        }
        for name in ["if", "i0", "i01", "i10001", "ij", "int"] {
            assert!(!is_probe(name), "{name}");
        }
        assert!(parse("1 +").is_err());
        assert!(parse("(1").is_err());
        assert!(parse("v(a").is_err());
    }
}

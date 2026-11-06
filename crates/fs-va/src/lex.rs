//! Lexer over the preprocessed text. Numbers keep the integer/real distinction (Verilog-A
//! integer arithmetic differs: `1/2 == 0`); real literals take the SI scale factors
//! `T G M K k m u n p f a`.

use crate::pp::PpOutput;
use crate::{Decline, Loc, VaResult};

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Ident(String),
    /// `$name` (system function or task).
    Sys(String),
    Int(i64),
    Real(f64),
    Str(String),
    /// Operators and punctuation, longest match first (`<+`, `**`, `(*`, `*)`, ...).
    P(&'static str),
    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    pub loc: Loc,
}

const PUNCT: &[&str] = &[
    "<<<", ">>>", "===", "!==", "<+", "**", "(*", "*)", "==", "!=", "<=", ">=", "&&", "||", "<<",
    ">>", "~^", "^~", "~&", "~|", "->", "+:", "-:", "(", ")", "[", "]", "{", "}", ",", ";", ":",
    "?", "=", "<", ">", "+", "-", "*", "/", "%", "!", "~", "&", "|", "^", "@", "#", ".", "'",
];

fn is_id_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_'
}
fn is_id(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'$'
}

pub fn lex(pp: &PpOutput) -> VaResult<Vec<Token>> {
    let s = &pp.text;
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let loc = pp.loc_at(i);
        let st = i;
        if is_id_start(c) {
            while i < b.len() && is_id(b[i]) {
                i += 1;
            }
            out.push(Token {
                tok: Tok::Ident(s[st..i].to_string()),
                loc,
            });
            continue;
        }
        if c == b'\\' {
            // Backslash-newline outside a `define body: line continuation
            // (accepted by ADMS/OpenVAF; fbh_hbt splits a net declaration
            // this way). Trailing blanks and CR before the newline are allowed.
            let mut j = i + 1;
            while j < b.len() && (b[j] == b' ' || b[j] == b'\t' || b[j] == b'\r') {
                j += 1;
            }
            if j < b.len() && b[j] == b'\n' {
                i = j + 1;
                continue;
            }
            return Err(Decline::new(
                "va:lex:escaped_identifier",
                loc,
                "escaped identifiers are not supported",
            ));
        }
        if c == b'$' {
            i += 1;
            while i < b.len() && is_id(b[i]) {
                i += 1;
            }
            out.push(Token {
                tok: Tok::Sys(s[st..i].to_string()),
                loc,
            });
            continue;
        }
        if c == b'"' {
            i += 1;
            let mut v = String::new();
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' && i + 1 < b.len() {
                    i += 1;
                    v.push(match b[i] {
                        b'n' => '\n',
                        b't' => '\t',
                        b'\\' => '\\',
                        b'"' => '"',
                        o => o as char,
                    });
                    i += 1;
                    continue;
                }
                let ch = s[i..].chars().next().unwrap_or(' ');
                v.push(ch);
                i += ch.len_utf8();
            }
            if i >= b.len() {
                return Err(Decline::new("va:lex:string", loc, "unterminated string"));
            }
            i += 1;
            out.push(Token {
                tok: Tok::Str(v),
                loc,
            });
            continue;
        }
        if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            let (t, n) = number(&s[i..], loc)?;
            i += n;
            out.push(Token { tok: t, loc });
            continue;
        }
        match PUNCT.iter().find(|p| s[i..].starts_with(**p)) {
            Some(p) => {
                // `(*)` is an event wildcard, not an attribute start
                if *p == "(*" && s[i..].starts_with("(*)") {
                    out.push(Token {
                        tok: Tok::P("("),
                        loc,
                    });
                    i += 1;
                    continue;
                }
                i += p.len();
                out.push(Token {
                    tok: Tok::P(p),
                    loc,
                });
            }
            None => {
                let ch = s[i..].chars().next().unwrap_or('?');
                return Err(Decline::new(
                    "va:lex:char",
                    loc,
                    format!("unexpected character {ch:?}"),
                ));
            }
        }
    }
    out.push(Token {
        tok: Tok::Eof,
        loc: pp.loc_at(b.len()),
    });
    Ok(out)
}

/// One number literal at the start of `s`: returns the token and its length.
fn number(s: &str, loc: Loc) -> VaResult<(Tok, usize)> {
    let b = s.as_bytes();
    let mut i = 0;
    let digits = |i: &mut usize| {
        while *i < b.len() && (b[*i].is_ascii_digit() || b[*i] == b'_') {
            *i += 1;
        }
    };
    digits(&mut i);
    if b.get(i) == Some(&b'\'') {
        return Err(Decline::new(
            "va:lex:based_number",
            loc,
            "sized/based literals are not supported",
        ));
    }
    let mut real = false;
    if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(|d| d.is_ascii_digit()) {
        real = true;
        i += 1;
        digits(&mut i);
    } else if b.get(i) == Some(&b'.') && !b.get(i + 1).is_some_and(|d| is_id_start(*d)) {
        // `1.` is a real
        real = true;
        i += 1;
    }
    let mut j = i;
    if matches!(b.get(j), Some(b'e') | Some(b'E')) {
        j += 1;
        if matches!(b.get(j), Some(b'+') | Some(b'-')) {
            j += 1;
        }
        if b.get(j).is_some_and(|d| d.is_ascii_digit()) {
            digits(&mut j);
            real = true;
            i = j;
        }
    }
    let text: String = s[..i].chars().filter(|c| *c != '_').collect();
    // SI scale factor directly after the mantissa (not followed by an identifier char):
    // the value is the exact decimal string with the exponent folded in, rounded once, so
    // `1.5p` == 1.5e-12 bit for bit.
    let scale: Option<i32> = match b.get(i) {
        Some(&c) if !b.get(i + 1).is_some_and(|d| is_id(*d)) => match c {
            b'T' => Some(12),
            b'G' => Some(9),
            b'M' => Some(6),
            b'K' | b'k' => Some(3),
            b'm' => Some(-3),
            b'u' => Some(-6),
            b'n' => Some(-9),
            b'p' => Some(-12),
            b'f' => Some(-15),
            b'a' => Some(-18),
            _ => None,
        },
        _ => None,
    };
    if let Some(exp) = scale {
        let (mant, e0) = match text.find(['e', 'E']) {
            Some(k) => (&text[..k], text[k + 1..].parse::<i32>().unwrap_or(0)),
            None => (&text[..], 0),
        };
        let v: f64 = format!("{mant}e{}", e0 + exp)
            .parse()
            .map_err(|_| Decline::new("va:lex:number", loc, "bad number"))?;
        return Ok((Tok::Real(v), i + 1));
    }
    if real {
        let v: f64 = text
            .parse()
            .map_err(|_| Decline::new("va:lex:number", loc, format!("bad number {text}")))?;
        Ok((Tok::Real(v), i))
    } else {
        match text.parse::<i64>() {
            Ok(v) if v <= i32::MAX as i64 => Ok((Tok::Int(v), i)),
            // integers are 32-bit in Verilog-A; a larger literal is taken as real
            _ => {
                let v: f64 = text
                    .parse()
                    .map_err(|_| Decline::new("va:lex:number", loc, "bad number"))?;
                Ok((Tok::Real(v), i))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(s: &str) -> Vec<Tok> {
        let pp = PpOutput {
            text: s.to_string(),
            map: vec![(0, Loc::default())],
        };
        lex(&pp).unwrap().into_iter().map(|t| t.tok).collect()
    }

    #[test]
    fn numbers() {
        assert_eq!(
            toks("1 2.5 1e-3 1.5p 3k 7.0e2 1_000"),
            vec![
                Tok::Int(1),
                Tok::Real(2.5),
                Tok::Real(1e-3),
                Tok::Real(1.5e-12),
                Tok::Real(3e3),
                Tok::Real(7e2),
                Tok::Int(1000),
                Tok::Eof
            ]
        );
    }

    #[test]
    fn operators_and_attrs() {
        assert_eq!(
            toks("I(a,b) <+ x**2; (* desc=\"d\" *) $vt"),
            vec![
                Tok::Ident("I".into()),
                Tok::P("("),
                Tok::Ident("a".into()),
                Tok::P(","),
                Tok::Ident("b".into()),
                Tok::P(")"),
                Tok::P("<+"),
                Tok::Ident("x".into()),
                Tok::P("**"),
                Tok::Int(2),
                Tok::P(";"),
                Tok::P("(*"),
                Tok::Ident("desc".into()),
                Tok::P("="),
                Tok::Str("d".into()),
                Tok::P("*)"),
                Tok::Sys("$vt".into()),
                Tok::Eof
            ]
        );
    }
}

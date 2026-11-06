//! Card tokenizer (ported from the reference converter).
//!
//! Whitespace split that keeps `()`, `{}` and quoted groups together (`PULSE(0 1 ...)`, `V(a)`,
//! `{x*2}`) and glues `a = b` into `a=b` (never `==`). A `key=value,` list continues over the
//! next token (`tc=1m, 2u` is one token `tc=1m,2u`). A `}` that closes the outermost brace and
//! is directly followed by `name=` ends the token (`{1k}tc=0.01` is `{1k} tc=0.01`, LTspice
//! 17.2.4, probes lt2 and `tests/decks/front/fe2/parse/brace_kv`).

/// Split a card into tokens.
pub fn split_tokens(s: &str) -> Vec<String> {
    let mut toks: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            cur.push(c);
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '(' | '{' => depth += 1,
            ')' | '}' => depth -= 1,
            _ => {}
        }
        if c.is_whitespace() && depth <= 0 {
            if !cur.is_empty() {
                toks.push(std::mem::take(&mut cur));
            }
            continue;
        }
        cur.push(c);
        if c == '}' && depth == 0 && starts_kv(&s[i + 1..]) {
            toks.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        toks.push(cur);
    }
    let mut merged: Vec<String> = Vec::with_capacity(toks.len());
    for t in toks {
        if let Some(last) = merged.last_mut() {
            let glue_eq = (t.starts_with('=') || last.ends_with('=')) && !last.ends_with("==");
            let glue_list = kv(last).is_some() && (last.ends_with(',') || t.starts_with(','));
            if glue_eq || glue_list {
                last.push_str(&t);
                continue;
            }
        }
        merged.push(t);
    }
    merged
}

/// `s` starts with `name=` (an identifier, optional blanks, `=` that is not `==`).
fn starts_kv(s: &str) -> bool {
    let b = s.as_bytes();
    if !b
        .first()
        .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
    {
        return false;
    }
    let mut i = 1;
    while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
        i += 1;
    }
    while i < b.len() && matches!(b[i], b' ' | b'\t') {
        i += 1;
    }
    b.get(i) == Some(&b'=') && b.get(i + 1) != Some(&b'=')
}

/// `name=value` with a SPICE identifier name.
pub fn kv(tok: &str) -> Option<(&str, &str)> {
    let eq = tok.find('=')?;
    let name = &tok[..eq];
    let mut ch = name.chars();
    let first = ch.next()?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return None;
    }
    if !ch.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    Some((name, &tok[eq + 1..]))
}

/// Split at `sep` characters at bracket depth 0 (quotes respected); parts trimmed.
pub fn split_top(s: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    for c in s.chars() {
        if let Some(q) = quote {
            cur.push(c);
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '(' | '{' => depth += 1,
            ')' | '}' => depth -= 1,
            _ => {}
        }
        if c == sep && depth == 0 {
            out.push(cur.trim().to_string());
            cur.clear();
            continue;
        }
        cur.push(c);
    }
    out.push(cur.trim().to_string());
    out
}

/// Strip one pair of enclosing `{}` (if balanced inside) or quotes.
pub fn unbrace(s: &str) -> &str {
    let t = s.trim();
    if t.len() >= 2 && t.starts_with('{') && t.ends_with('}') && balanced(&t[1..t.len() - 1]) {
        return t[1..t.len() - 1].trim();
    }
    if t.len() >= 2
        && ((t.starts_with('\'') && t.ends_with('\'')) || (t.starts_with('"') && t.ends_with('"')))
    {
        return t[1..t.len() - 1].trim();
    }
    t
}

/// Brackets balanced and never negative.
pub fn balanced(s: &str) -> bool {
    let mut d = 0i32;
    for c in s.chars() {
        match c {
            '(' | '{' => d += 1,
            ')' | '}' => {
                d -= 1;
                if d < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    d == 0
}

/// `NAME(...)` with the inner text: `PULSE(0 1 2)` -> ("PULSE", "0 1 2").
pub fn call_form(tok: &str) -> Option<(&str, &str)> {
    let open = tok.find('(')?;
    if !tok.ends_with(')') {
        return None;
    }
    let name = tok[..open].trim();
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    Some((name, &tok[open + 1..tok.len() - 1]))
}

/// Split the arguments of a waveform/list: commas and whitespace at depth 0 separate.
pub fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in split_top(s, ',') {
        for t in split_tokens(&part) {
            if !t.is_empty() {
                out.push(t);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens() {
        assert_eq!(
            split_tokens("R1 a b {x * 2} tc = 1m, 2u m=2"),
            vec!["R1", "a", "b", "{x * 2}", "tc=1m,2u", "m=2"]
        );
        assert_eq!(
            split_tokens("V1 a 0 PULSE(0 1 0 1n) Rser = 1"),
            vec!["V1", "a", "0", "PULSE(0 1 0 1n)", "Rser=1"]
        );
        // the reference converter glues a following "=..." token (also "=="): kept for fidelity
        assert_eq!(split_tokens("a == b"), vec!["a==", "b"]);
        assert_eq!(split_tokens("x='a b' y"), vec!["x='a b'", "y"]);
        assert_eq!(
            split_tokens("R1 a b {1k}tc=0.01 G1 Iout={x}ref = -1"),
            vec![
                "R1", "a", "b", "{1k}", "tc=0.01", "G1", "Iout={x}", "ref=-1"
            ]
        );
        assert_eq!(
            split_tokens("x={a}+{b} y={a}==b"),
            vec!["x={a}+{b}", "y={a}==b"]
        );
        assert_eq!(kv("Rser=1"), Some(("Rser", "1")));
        assert_eq!(kv("V(a)=1"), None);
        assert_eq!(split_args("0 0, 1u {a}"), vec!["0", "0", "1u", "{a}"]);
        assert_eq!(unbrace("{a+b}"), "a+b");
        assert_eq!(unbrace("{a}+{b}"), "{a}+{b}");
    }
}

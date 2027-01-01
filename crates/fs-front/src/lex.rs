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
    while i < b.len() && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'_' | b'#')) {
        i += 1;
    }
    while i < b.len() && matches!(b[i], b' ' | b'\t') {
        i += 1;
    }
    b.get(i) == Some(&b'=') && b.get(i + 1) != Some(&b'=')
}

/// LTspice 17.2.4's reading of a `.subckt` / `X` parameter list: `toks` are the tokens from the first
/// `name=value` (or `params:` marker) on. A bare token continues the value before it,
/// joined with a blank (`P=2 + 3` is 5, `P=2 / 4` is 0.5, `P=2 3` is the unresolvable `2 3`);
/// a token that starts with `*` ends the list: it and every later token are ignored
/// (`PkZ=94.2 * {L} *1e6` is 94.2, and a `Q=5` after it is not read). Returns the glued tokens
/// and the ignored tail (empty when nothing was dropped).
pub fn glue_param_list(toks: &[String]) -> (Vec<String>, &[String]) {
    let mut out: Vec<String> = Vec::with_capacity(toks.len());
    for (i, t) in toks.iter().enumerate() {
        if t.starts_with('*') {
            return (out, &toks[i..]);
        }
        let tl = t.to_ascii_lowercase();
        let item = kv(t).is_some()
            || ["params:", "optional:", "text:"]
                .iter()
                .any(|m| tl.starts_with(m));
        // (`params:` alone is a marker: a bare token after it has no value to continue)
        match out.last_mut() {
            Some(last) if !item && is_param_kv(last) => {
                last.push(' ');
                last.push_str(t);
            }
            _ => out.push(t.clone()),
        }
    }
    (out, &[])
}

/// `name=value`, optionally written `params:name=value`.
fn is_param_kv(t: &str) -> bool {
    let t = match t.get(..7) {
        Some(p) if p.eq_ignore_ascii_case("params:") => &t[7..],
        _ => t,
    };
    kv(t).is_some()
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
    // `#`: `.param R#1=1k` (names of LTspice's own model files)
    if !ch.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '#')) {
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

/// The closest of `candidates` to `word` (edit distance at most 2, and less than a third of
/// the word's length + 1); ties keep the first.
pub fn suggest<'a>(word: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let limit = (word.chars().count() / 3 + 1).min(2);
    let mut best: Option<(usize, &str)> = None;
    for c in candidates {
        let d = edit_distance(word, c);
        if d <= limit && best.is_none_or(|(b, _)| d < b) {
            best = Some((d, c));
        }
    }
    best.map(|(_, c)| c)
}

/// Optimal-string-alignment distance (adjacent swaps count 1).
fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, v) in d[0].iter_mut().enumerate() {
        *v = j;
    }

    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut v = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = v;
        }
    }
    d[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (LTspice 17.2.4 probes).
    #[test]
    fn param_list_glue() {
        let g = |s: &str| {
            let t = split_tokens(s);
            let (a, b) = glue_param_list(&t);
            (a.join("|"), b.join(" "))
        };
        assert_eq!(
            g("L=1 PkZ=94.2 * {L} *1e6"),
            ("L=1|PkZ=94.2".into(), "* {L} *1e6".into())
        );
        assert_eq!(g("P=2 + 3 Q=5"), ("P=2 + 3|Q=5".into(), String::new()));
        assert_eq!(g("P=2 *3 Q=5"), ("P=2".into(), "*3 Q=5".into()));
        assert_eq!(
            g("params: P=2 / 4 params:Q=1 - 2"),
            ("params:|P=2 / 4|params:Q=1 - 2".into(), String::new())
        );
        assert_eq!(g("params: 3"), ("params:|3".into(), String::new()));
    }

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

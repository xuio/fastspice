//! File decoding and card splitting.
//!
//! - Encodings: BOM (UTF-16 LE/BE, UTF-8), else NULs in the first 100 bytes => UTF-16 LE
//!   (lenient), else UTF-8 if valid, else latin-1.
//! - The first line of a deck is the title; included files have none.
//! - Comments: `*` (and `#`) at line start; `;` anywhere, at any bracket depth, starts
//!   a comment to the end of the physical line (LTspice 17.2.4, probes lt1 and
//!   `tests/decks/front/fe2/parse/semi*`: `D(Ron=1 Roff=1G; Vfwd=5m)` drops `Vfwd`). A `$`
//!   standing alone (at line start or after a space/tab, and followed by a space/tab or the line
//!   end) starts a comment to the end of the physical line, at any bracket depth; any other `$` is
//!   text (`n$1`, `$G_X`, `$n`, `1k$2k`, `1k $2k`). LTspice 17.2.4, probes
//!   `tests/decks/front/fe/dl_*` (deck, LTspice- and PSpice-dialect libraries alike).
//! - `+` continues the previous non-comment card (comment lines in between are skipped); the
//!   `;` stripping is per physical line.
//! - Cadence-encrypted blocks (`$CDNENCSTART*` ... `$CDNENCFINISH*`) are skipped and reported.
//! - LTspice's encrypted model files (`<Binary File>` header, [`is_lt_binary`]) are not text: the
//!   loader declines them without splitting.
//!
//! - `.file NAME` .. `.endf` (SIMetrix) is one card: its lines are text of another language.
//!
//! `.end` is handled by the structure pass (it needs to know which file it is in).

use std::borrow::Cow;

/// A logical card: text without comments and continuations joined, with its first line.
#[derive(Clone, Debug)]
pub struct Card {
    pub text: String,
    pub line: u32,
}

#[derive(Clone, Debug, Default)]
pub struct SplitFile {
    pub title: String,
    pub cards: Vec<Card>,
    /// First line of each encrypted block.
    pub encrypted: Vec<u32>,
    /// `+` lines without a preceding card.
    pub orphan_continuations: Vec<u32>,
    pub encoding: &'static str,
    /// The file is an LTspice-encrypted binary model file ([`is_lt_binary`]); no cards.
    pub binary: bool,
    /// PSpice-dialect reading rules that fired ([`split_ps`]): (line, feature key, message),
    /// reported as notes by the loader.
    pub ps_rules: Vec<(u32, crate::Severity, &'static str, String)>,
    /// The built-in PSpice parts it names, once looked for (`library.rs`).
    pub std_names: std::sync::OnceLock<std::collections::BTreeSet<&'static str>>,
}

/// LTspice's encrypted model format: the file starts (after line breaks) with `<Binary File>`
/// (all 2451 such files of the LTspice 17.2.4 library begin `\r\n<Binary File>\r\n\r\n\x1a`).
/// Such bytes must never be read as cards (they decode to garbage that could parse).
pub fn is_lt_binary(raw: &[u8]) -> bool {
    let start = raw
        .iter()
        .position(|b| !matches!(b, b'\r' | b'\n' | b' ' | b'\t'))
        .unwrap_or(raw.len());
    raw[start..].starts_with(b"<Binary File>")
}

/// Cut a physical line at a `$` comment (see the module docs): the first `$` that is at the line
/// start or after a space/tab and is followed by a space/tab or the line end.
pub fn strip_dollar(s: &str) -> &str {
    let b = s.as_bytes();
    for i in 0..b.len() {
        if b[i] == b'$'
            && (i == 0 || matches!(b[i - 1], b' ' | b'\t'))
            && (i + 1 == b.len() || matches!(b[i + 1], b' ' | b'\t'))
        {
            return &s[..i];
        }
    }
    s
}

/// Decode raw file bytes to text. Valid UTF-8 (with or without BOM) is borrowed, not copied.
pub fn decode(raw: &[u8]) -> (Cow<'_, str>, &'static str) {
    fn utf16(b: &[u8], le: bool) -> String {
        let units = b.chunks_exact(2).map(|c| {
            if le {
                u16::from_le_bytes([c[0], c[1]])
            } else {
                u16::from_be_bytes([c[0], c[1]])
            }
        });
        char::decode_utf16(units)
            .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect()
    }
    if let Some(r) = raw.strip_prefix(&[0xff, 0xfe]) {
        return (Cow::Owned(utf16(r, true)), "utf-16le-bom");
    }
    if let Some(r) = raw.strip_prefix(&[0xfe, 0xff]) {
        return (Cow::Owned(utf16(r, false)), "utf-16be-bom");
    }
    if let Some(r) = raw.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        return (String::from_utf8_lossy(r), "utf-8-bom");
    }
    if raw[..raw.len().min(100)].contains(&0) {
        return (Cow::Owned(utf16(raw, true)), "utf-16le");
    }
    match std::str::from_utf8(raw) {
        Ok(s) => (Cow::Borrowed(s), "utf-8"),
        Err(_) => (
            Cow::Owned(raw.iter().map(|&b| b as char).collect()),
            "latin-1",
        ),
    }
}

/// Strip a `;` comment (module docs). `;` is ASCII, which in UTF-8 never occurs inside a
/// multi-byte character.
pub(crate) fn strip_comment(s: &str) -> &str {
    match s.as_bytes().iter().position(|&c| c == b';') {
        Some(i) => &s[..i],
        None => s,
    }
}

/// Physical lines of `text`, borrowed: a line ends at `\r\n`, a lone `\r` or a lone `\n`
/// (leftmost first), and the text after the last break is a line too (possibly empty).
pub(crate) fn physical_lines(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(text);
    std::iter::from_fn(move || {
        let r = rest?;
        let b = r.as_bytes();
        match b.iter().position(|&c| c == b'\n' || c == b'\r') {
            Some(i) => {
                let brk = if b[i] == b'\r' && b.get(i + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                };
                rest = Some(&r[i + brk..]);
                Some(&r[..i])
            }
            None => {
                rest = None;
                Some(r)
            }
        }
    })
}

/// `line.to_ascii_uppercase().contains(needle)` without the copy, for an ASCII-uppercase
/// `needle` starting with `$` (a case-invariant byte, used as the prefilter).
fn contains_upper(line: &str, needle: &[u8]) -> bool {
    let b = line.as_bytes();
    let n = needle.len();
    b.len() >= n
        && (0..=b.len() - n).any(|i| b[i] == b'$' && b[i..i + n].eq_ignore_ascii_case(needle))
}

/// Split decoded text into cards.
pub fn split(text: &str, has_title: bool) -> SplitFile {
    split_with(text, has_title, false)
}

/// [`split`] of a PSpice-dialect file (PSpice reading rules P1/P1b/P2):
/// - P1: a physical line that starts with `(` directly after a `.MODEL <name> <type>` card that
///   has no parameters yet (the previous physical line) continues that card, as if it started
///   with `+` (vendor libraries write `.MODEL D_D1 D` / `( IS=1e-15 ... )`). PSpice Reference
///   Guide, ".MODEL" and "continuation lines" (P1). Any other
///   `(`-started line stays a card of its own and is declined as before.
/// - P1b: `name=value` parameters on that line without `+` also continue the card, with the
///   warning `ps:model:params-without-plus`.
/// - P2: inside a `{...}` expression, inner braces whose nesting crosses parentheses
///   (`{ IF(c,0, {2u*(1+x))} }`) are accepted only when both readings (inner braces as
///   parentheses, inner braces dropped) parse to the same expression; the card text then gets
///   the parenthesis reading. Otherwise the text is kept and the expression is declined
///   (`syntax:expr`). Properly nested inner braces need no rule (they already group).
pub fn split_ps(text: &str, has_title: bool) -> SplitFile {
    let mut out = split_with(text, has_title, true);
    for c in &mut out.cards {
        if let Some(t) = ps_brace_crossing(&c.text) {
            out.ps_rules.push((
                c.line,
                crate::Severity::Note,
                "ps:expr:brace-crossing",
                "inner braces crossing parentheses read as parentheses (both readings agree)"
                    .to_string(),
            ));
            c.text = t;
        }
    }
    out
}

/// True if `card` is `.model <name> <type>` with nothing after the type (P1).
fn is_bare_model_header(card: &str) -> bool {
    let mut it = card.split_ascii_whitespace();
    let first = it.next().unwrap_or("");
    first.eq_ignore_ascii_case(".model")
        && it.next().is_some()
        && it.next().is_some_and(|t| !t.contains(['(', '=', '{']))
        && it.next().is_none()
}

/// P2: the card text with crossing inner braces resolved, or `None` if no top-level brace
/// expression of the card crosses (or the readings disagree / do not parse).
fn ps_brace_crossing(text: &str) -> Option<String> {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
    let mut i = 0;
    let mut last = 0;
    while i < b.len() {
        if b[i] != b'{' {
            i += 1;
            continue;
        }
        // region = this `{` up to its matching `}` counted over braces only
        let mut d = 0i32;
        let mut end = None;
        for (j, &c) in b.iter().enumerate().skip(i) {
            match c {
                b'{' => d += 1,
                b'}' => {
                    d -= 1;
                    if d == 0 {
                        end = Some(j);
                        break;
                    }
                }
                _ => {}
            }
        }
        let e = end?;
        let inner = &text[i + 1..e];
        if inner.contains('{') && crosses(inner) {
            let as_paren: String = inner
                .chars()
                .map(|c| match c {
                    '{' => '(',
                    '}' => ')',
                    c => c,
                })
                .collect();
            let dropped: String = inner.chars().filter(|&c| c != '{' && c != '}').collect();
            match (crate::ast::parse(&as_paren), crate::ast::parse(&dropped)) {
                (Ok(a), Ok(d)) if a == d => {
                    out.push_str(&text[last..i + 1]);
                    out.push_str(&as_paren);
                    last = e;
                    changed = true;
                }
                _ => {}
            }
        }
        i = e + 1;
    }
    if !changed {
        return None;
    }
    out.push_str(&text[last..]);
    Some(out)
}

/// True if the brackets of `s` do not nest properly (a `)` closes a `{` or a `}` closes a `(`)
/// while the combined bracket count stays balanced.
fn crosses(s: &str) -> bool {
    let mut st: Vec<char> = Vec::new();
    let mut crossed = false;
    for c in s.chars() {
        match c {
            '(' | '{' => st.push(c),
            ')' | '}' => {
                let want = if c == ')' { '(' } else { '{' };
                match st.pop() {
                    Some(o) if o == want => {}
                    Some(_) => crossed = true,
                    None => return false,
                }
            }
            _ => {}
        }
    }
    crossed && st.is_empty()
}

fn split_with(text: &str, has_title: bool, ps: bool) -> SplitFile {
    let mut out = SplitFile::default();
    let mut in_enc = false;
    // P1: slot of the per-file note in `ps_rules` and number of `(` continuation lines
    let mut paren_note: Option<usize> = None;
    let mut paren_uses = 0usize;
    // last physical line that contributed to the last card (P1 adjacency)
    let mut last_line = 0u32;
    let mut in_file = false;
    for (idx, raw) in physical_lines(text).enumerate() {
        let lineno = idx as u32 + 1;
        if idx == 0 && has_title {
            out.title = raw.trim().to_string();
            continue;
        }
        let first = raw.split_whitespace().next().unwrap_or("");
        let opens = first.eq_ignore_ascii_case(".file");
        if opens || in_file {
            in_file = !first.eq_ignore_ascii_case(".endf");
            match out.cards.last_mut().filter(|_| !opens) {
                Some(c) => {
                    c.text.push('\n');
                    c.text.push_str(raw);
                }
                None => out.cards.push(Card {
                    text: raw.trim().to_string(),
                    line: lineno,
                }),
            }
            continue;
        }
        if in_enc {
            if contains_upper(raw, b"$CDNENCFINISH") {
                in_enc = false;
            }
            continue;
        }
        if contains_upper(raw, b"$CDNENCSTART") {
            in_enc = true;
            out.encrypted.push(lineno);
            continue;
        }
        let t = strip_dollar(raw).trim_start();
        if t.is_empty() || t.starts_with('*') || t.starts_with('#') || t.starts_with(';') {
            continue;
        }
        let paren_cont = ps
            && t.starts_with('(')
            && last_line + 1 == lineno
            && out
                .cards
                .last()
                .is_some_and(|c| is_bare_model_header(&c.text));
        if paren_cont {
            let seg = strip_comment(t);
            let seg = seg.trim();
            if let Some(last) = out.cards.last_mut() {
                last.text.push(' ');
                last.text.push_str(seg);
                // one note per file (at the first use) naming the lenient rule; its text with
                // the count is filled in after the split
                paren_uses += 1;
                if paren_note.is_none() {
                    paren_note = Some(out.ps_rules.len());
                    out.ps_rules.push((
                        lineno,
                        crate::Severity::Notice,
                        "ps:model:paren-continuation",
                        String::new(),
                    ));
                }
            }
            last_line = lineno;
            continue;
        }
        // P1b: `name=value` parameters on the line after a bare `.MODEL` card without `+` are the
        // model's: the file means nothing else. With a warning, because the
        // '+' is missing
        let kv_cont = ps
            && last_line + 1 == lineno
            && t.split_ascii_whitespace()
                .next()
                .is_some_and(|w| crate::lex::kv(w).is_some())
            && out
                .cards
                .last()
                .is_some_and(|c| is_bare_model_header(&c.text));
        if kv_cont {
            out.ps_rules.push((
                lineno,
                crate::Severity::Warning,
                "ps:model:params-without-plus",
                "the parameters on this line, without '+' after a bare .MODEL card, are read as the \
                 model's"
                    .to_string(),
            ));
            if let Some(last) = out.cards.last_mut() {
                last.text.push(' ');
                last.text.push_str(strip_comment(t).trim());
            }
            last_line = lineno;
            continue;
        }
        if let Some(rest) = t.strip_prefix('+') {
            match out.cards.last_mut() {
                Some(last) => {
                    last_line = lineno;
                    let seg = strip_comment(rest);
                    let seg = seg.trim();
                    if !seg.is_empty() {
                        last.text.push(' ');
                        last.text.push_str(seg);
                    }
                }
                None => out.orphan_continuations.push(lineno),
            }
            continue;
        }
        let seg = strip_comment(t);
        let seg = seg.trim_end();
        if seg.is_empty() {
            // a card that was only a comment: later `+` lines still attach to the previous card
            continue;
        }
        out.cards.push(Card {
            text: seg.to_string(),
            line: lineno,
        });
        last_line = lineno;
    }
    if let Some(i) = paren_note {
        out.ps_rules[i].3 = format!(
            "lenient PSpice reading: a line starting with '(' \
             directly after a bare '.MODEL <name> <type>' card continues that card; {paren_uses} \
             such line(s) in this file, first here"
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_and_comments() {
        let s = "title line\n* comment\nR1 a b 1k ; c\n+ tc=1m\n* between\n+ m=2\nV1 n$1 0 {if(a;b)}\n.end\n";
        let f = split(s, true);
        assert_eq!(f.title, "title line");
        assert_eq!(f.cards.len(), 3);
        assert_eq!(f.cards[0].text, "R1 a b 1k tc=1m m=2");
        // `;` cuts inside braces too (LTspice: probe fe2/parse/semi_brace stops on the `{`)
        assert_eq!(f.cards[1].text, "V1 n$1 0 {if(a");
        assert_eq!(f.cards[1].line, 7);
    }

    #[test]
    fn encodings() {
        let mut b = vec![0xff, 0xfe];
        for c in "R1 a b 1\n".encode_utf16() {
            b.extend_from_slice(&c.to_le_bytes());
        }
        assert_eq!(decode(&b).0, "R1 a b 1\n");
        let nb: Vec<u8> = "R1 a b 1\n"
            .encode_utf16()
            .flat_map(|c| c.to_le_bytes())
            .collect();
        assert_eq!(decode(&nb), (Cow::Borrowed("R1 a b 1\n"), "utf-16le"));
        assert_eq!(decode(&[0x31, 0xb5]).0, "1µ");
        assert_eq!(decode("1µ".as_bytes()), (Cow::Borrowed("1µ"), "utf-8"));
    }

    #[test]
    fn dollar_comments() {
        let s = "$\n$ R9 a b 1\n   $ x\nR1 a 0 1k $ 2k\nR2 a n$1 1k$2k\nR3 a $n 1k $2k\n\
                 R4 a 0 {1k $ 2}\nR5 a 0\n+ 1k $ x\n+ tc=0\nV1 $G_X 0 1\t$\tc\n.param x=1 $ y=2\n";
        let f = split(s, false);
        let t: Vec<&str> = f.cards.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(
            t,
            vec![
                "R1 a 0 1k",
                "R2 a n$1 1k$2k",
                "R3 a $n 1k $2k",
                "R4 a 0 {1k",
                "R5 a 0 1k tc=0",
                "V1 $G_X 0 1",
                ".param x=1"
            ]
        );
        assert_eq!(strip_dollar("$"), "");
        assert_eq!(strip_dollar("a $"), "a ");
        assert_eq!(strip_dollar("a$ b"), "a$ b");
    }

    #[test]
    fn lt_binary_header() {
        assert!(is_lt_binary(b"\r\n<Binary File>\r\n\r\n\x1a\x00\xff"));
        assert!(is_lt_binary(b"<Binary File>"));
        assert!(!is_lt_binary(b"* <Binary File>\n"));
        assert!(!is_lt_binary(b""));
    }

    #[test]
    fn encrypted_blocks() {
        let s = "R1 a b 1\n$CDNENCSTART_ADV2\nABCDEF\n$CDNENCFINISH_ADV2\nR2 a b 2\n";
        let f = split(s, false);
        assert_eq!(f.cards.len(), 2);
        assert_eq!(f.encrypted, vec![2]);
    }

    // The pre-S4-c implementation (owned copies), kept as the reference for bit-identity.
    fn ref_decode(raw: &[u8]) -> (String, &'static str) {
        fn utf16(b: &[u8], le: bool) -> String {
            let units = b.chunks_exact(2).map(|c| {
                if le {
                    u16::from_le_bytes([c[0], c[1]])
                } else {
                    u16::from_be_bytes([c[0], c[1]])
                }
            });
            char::decode_utf16(units)
                .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect()
        }
        if let Some(r) = raw.strip_prefix(&[0xff, 0xfe]) {
            return (utf16(r, true), "utf-16le-bom");
        }
        if let Some(r) = raw.strip_prefix(&[0xfe, 0xff]) {
            return (utf16(r, false), "utf-16be-bom");
        }
        if let Some(r) = raw.strip_prefix(&[0xef, 0xbb, 0xbf]) {
            return (String::from_utf8_lossy(r).into_owned(), "utf-8-bom");
        }
        if raw[..raw.len().min(100)].contains(&0) {
            return (utf16(raw, true), "utf-16le");
        }
        match std::str::from_utf8(raw) {
            Ok(s) => (s.to_string(), "utf-8"),
            Err(_) => (raw.iter().map(|&b| b as char).collect(), "latin-1"),
        }
    }

    fn ref_strip_comment(s: &str) -> &str {
        s.split(';').next().unwrap_or(s)
    }

    fn ref_split(text: &str, has_title: bool) -> SplitFile {
        let mut out = SplitFile::default();
        let mut in_enc = false;
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        for (idx, raw) in text.split('\n').enumerate() {
            let lineno = idx as u32 + 1;
            if idx == 0 && has_title {
                out.title = raw.trim().to_string();
                continue;
            }
            if in_enc {
                if raw.to_ascii_uppercase().contains("$CDNENCFINISH") {
                    in_enc = false;
                }
                continue;
            }
            if raw.to_ascii_uppercase().contains("$CDNENCSTART") {
                in_enc = true;
                out.encrypted.push(lineno);
                continue;
            }
            let t = strip_dollar(raw).trim_start();
            if t.is_empty() || t.starts_with('*') || t.starts_with('#') || t.starts_with(';') {
                continue;
            }
            if let Some(rest) = t.strip_prefix('+') {
                match out.cards.last_mut() {
                    Some(last) => {
                        let seg = ref_strip_comment(rest);
                        let seg = seg.trim();
                        if !seg.is_empty() {
                            last.text.push(' ');
                            last.text.push_str(seg);
                        }
                    }
                    None => out.orphan_continuations.push(lineno),
                }
                continue;
            }
            let seg = ref_strip_comment(t);
            let seg = seg.trim_end();
            if seg.is_empty() {
                continue;
            }
            out.cards.push(Card {
                text: seg.to_string(),
                line: lineno,
            });
        }
        out
    }

    fn same_split(a: &SplitFile, b: &SplitFile) -> bool {
        a.title == b.title
            && a.encrypted == b.encrypted
            && a.orphan_continuations == b.orphan_continuations
            && a.encoding == b.encoding
            && a.binary == b.binary
            && a.cards.len() == b.cards.len()
            && a.cards
                .iter()
                .zip(&b.cards)
                .all(|(x, y)| x.text == y.text && x.line == y.line)
    }

    /// Deterministic pseudo-random texts over the bytes/tokens the splitter reacts to, incl.
    /// CR/LF mixes, non-ASCII, brackets, comments and encrypted-block markers.
    fn gen_texts() -> Vec<String> {
        const TOK: &[&str] = &[
            "\r",
            "\n",
            "\r\n",
            "\n\r",
            ";",
            "(",
            ")",
            "{",
            "}",
            "$",
            " $ ",
            "+",
            "*",
            "#",
            " ",
            "\t",
            "µ",
            "é",
            "Ω",
            "€",
            "R1 a b 1k",
            ".param x=1",
            "$CDNENCSTART_A",
            "$cdnencstart",
            "$CdnEncFinish_A",
            "$CDNENCFINISH",
            "x$CDNENCSTARTy",
            "$CDNENC",
            "ı",
            "ſ",
            "K",
            "a",
            "1",
        ];
        let mut seed: u64 = 0x5eed_1234_abcd_0001;
        let mut out = vec![
            String::new(),
            "\r".into(),
            "\n".into(),
            "\r\r\n".into(),
            "t\r\n+ a\r\r\n+ b\n\r".into(),
            "title\rR1 a b 1 ; c (\r+ x) ; y\r\n+ z\n".into(),
        ];
        for _ in 0..4000 {
            let mut s = String::new();
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let n = (seed >> 33) % 40;
            for _ in 0..n {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                s.push_str(TOK[((seed >> 33) as usize) % TOK.len()]);
            }
            out.push(s);
        }
        out
    }

    #[test]
    fn split_matches_reference() {
        for t in gen_texts() {
            for title in [false, true] {
                assert!(
                    same_split(&split(&t, title), &ref_split(&t, title)),
                    "{t:?} {title}"
                );
            }
            for line in t.split(['\r', '\n']) {
                assert_eq!(strip_comment(line), ref_strip_comment(line), "{line:?}");
            }
        }
    }

    #[test]
    fn decode_matches_reference() {
        let mut raws: Vec<Vec<u8>> = gen_texts().into_iter().map(String::into_bytes).collect();
        let extra: Vec<Vec<u8>> = raws
            .iter()
            .take(500)
            .flat_map(|r| {
                let s = String::from_utf8_lossy(r);
                let le: Vec<u8> = s.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
                let be: Vec<u8> = s.encode_utf16().flat_map(|c| c.to_be_bytes()).collect();
                let mut latin = r.clone();
                latin.push(0xb5);
                vec![
                    [&[0xff, 0xfe][..], &le].concat(),
                    [&[0xfe, 0xff][..], &be].concat(),
                    [&[0xef, 0xbb, 0xbf][..], r].concat(),
                    [&[0xef, 0xbb, 0xbf][..], &latin].concat(),
                    le,
                    latin,
                ]
            })
            .collect();
        raws.extend(extra);
        raws.push(vec![0xff, 0xfe, 0x41]);
        for r in &raws {
            let (a, ea) = decode(r);
            let (b, eb) = ref_decode(r);
            assert_eq!((a.as_ref(), ea), (b.as_str(), eb), "{r:?}");
        }
    }
}

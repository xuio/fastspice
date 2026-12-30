//! A deck taken to pieces, for a program that changes some of them and writes the rest as it was
//! (`fastspice.Circuit.load`). The pieces in their order are the text of the deck, byte for byte.

use std::path::Path;

use super::{encode, rewire::node_places, rewire::tokens};
use crate::FrontOptions;
use crate::diag::Diags;
use crate::lex::kv;
use crate::library::{Loader, model_at, split_assignments};
use crate::source::{self, strip_comment, strip_dollar};
use crate::vary::is_main_key;

/// A run of whole lines, their line ends included.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Piece {
    pub text: String,
    /// Of a card at the top level: its words, each with what it is. Else empty.
    ///
    /// `n` name, `o` node (`K`: coil), `m` model, subcircuit or controlling source, `v` value,
    /// `k` value as `R=1k`, `p` other `key=value`, `-` any other word.
    pub words: Vec<(char, String)>,
    /// The comment behind a card, and the comments between and behind its further lines.
    pub beside: String,
    pub below: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Pieces {
    pub encoding: &'static str,
    /// The title is the first, `.end` and what follows it the last.
    pub pieces: Vec<Piece>,
    /// Parts at the top level that cannot be changed: name in lower case, why.
    pub fixed: Vec<(String, String)>,
    /// All nodes at the top level, and those of the parts in included files.
    pub nodes: Vec<String>,
    pub elsewhere: Vec<String>,
}

/// Takes the deck at `path` to pieces; a schematic by its netlist.
pub fn pieces(path: &Path, opts: &FrontOptions) -> std::io::Result<Pieces> {
    let opts = &opts.netlisted(path);
    let raw = match &opts.swaps.text {
        Some(t) => t.to_vec(),
        None => std::fs::read(path)?,
    };
    let (text, encoding) = source::decode(&raw);
    if encode(&text, encoding) != raw {
        let m = "it has bytes that are no text, they would be lost";
        return Err(std::io::Error::other(m));
    }
    // what is wrong in the deck is said when it runs
    let mut diags = Diags::default();
    let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let mut loader = Loader::new(opts, &mut diags, &dir);
    loader.load_deck(path)?;
    let files = loader.splits();
    let split =
        (files.get(&0)).ok_or_else(|| std::io::Error::other("it cannot be read as text"))?;
    let lib = &loader.lib;
    let mut out = Pieces {
        encoding,
        ..Pieces::default()
    };

    // line of the deck -> the words of the part there
    let mut parts = std::collections::HashMap::new();
    for c in &lib.scopes[0].elems {
        let toks = tokens(&c.text);
        let Some(name) = toks.first().map(|n| n.to_lowercase()) else {
            continue;
        };
        if name.starts_with('.') {
            continue; // a `.machine` block, among the parts but none
        }
        let place = node_places(lib, &name, &toks);
        let nodes = place.clone().unwrap_or(1..1);
        let nodes = toks[nodes].iter().map(|n| n.to_lowercase());
        if c.loc.file != 0 {
            out.elsewhere.extend(nodes);
            let file = lib.files[c.loc.file as usize].path.file_name();
            let file = file.unwrap_or_default().to_string_lossy();
            out.fixed.push((name, format!("it is in the file {file}")));
            continue;
        }
        out.nodes.extend(nodes);
        match place {
            Ok(at) => {
                let model = model_at(lib, &name, &toks).ok();
                parts.insert(c.loc.line, words(&name, toks, at, model));
            }
            Err(why) => out.fixed.push((name, why)),
        }
    }

    let base = text.as_ptr() as usize;
    let lines: Vec<&str> = source::physical_lines(&text).collect();
    // where line `n` (from 0) begins
    let start = |n: usize| {
        lines
            .get(n)
            .map_or(text.len(), |l| l.as_ptr() as usize - base)
    };
    let plain = |from: usize, to: usize| Piece {
        text: text[start(from)..start(to)].to_string(),
        ..Piece::default()
    };
    out.pieces.push(plain(0, 1));
    let (mut next, mut depth) = (1, 0);
    let mut cards = split.cards.iter().peekable();
    while let Some(c) = cards.next() {
        let at = c.line as usize - 1;
        let toks = tokens(&c.text);
        let word = toks.first().map_or(String::new(), |w| w.to_lowercase());
        if word == ".end" {
            out.pieces.push(plain(next, at));
            next = at;
            break;
        }
        let top = depth == 0 && word != ".subckt";
        match word.as_str() {
            ".subckt" => depth += 1,
            ".ends" => depth -= 1,
            _ => {}
        }
        let words = match parts.remove(&c.line) {
            Some(w) if top => w,
            _ if top && word.starts_with('.') => card_words(&c.text, toks),
            _ => continue,
        };
        // its further lines: up to the last one with a `+`
        let to = cards.peek().map_or(lines.len(), |n| n.line as usize - 1);
        let own = |l: &&str| l.trim_start().starts_with(['+', '(']);
        let end = (split.encrypted.iter().map(|&e| e as usize - 1))
            .filter(|&e| e > at)
            .fold(to, usize::min);
        let end = lines[at + 1..end]
            .iter()
            .rposition(own)
            .map_or(at + 1, |i| at + i + 2);
        let mut notes = lines[at..end].iter().map(|l| comment(l).to_string());
        out.pieces.push(plain(next, at));
        out.pieces.push(Piece {
            words,
            beside: notes.next().unwrap_or_default(),
            below: notes.filter(|n| !n.is_empty()).collect(),
            ..plain(at, end)
        });
        next = end;
    }
    out.pieces.push(plain(next, lines.len()));
    Ok(out)
}

/// The comment of a line, the whole line if it is one.
fn comment(line: &str) -> &str {
    if line.trim_start().starts_with(['*', '#']) {
        return line;
    }
    &line[strip_comment(strip_dollar(line)).len()..]
}

/// What each word on the card of a part is.
fn words(
    name: &str,
    mut toks: Vec<String>,
    nodes: std::ops::Range<usize>,
    model: Option<usize>,
) -> Vec<(char, String)> {
    let letter = name.chars().next().unwrap_or(' ');
    let end = nodes.end;
    if letter == 'b' {
        // an expression may have blanks: `V=V(a) + 1`
        let rest = toks.split_off(end.min(toks.len())).join(" ");
        toks.extend(assignments(&rest).unwrap_or(vec![rest]));
    }
    let bare = |i: usize| toks.get(i).is_some_and(|t| kv(t).is_none());
    let word = |i: usize| {
        toks.get(i)
            .is_some_and(|t| t.starts_with(|c: char| c.is_alphabetic()))
    };
    let (mut model, mut value) = (model.filter(|_| letter != 'w'), None);
    match letter {
        'k' => {
            value = toks
                .iter()
                .rposition(|t| kv(t).is_none())
                .filter(|&i| i > 1)
        }
        'r' | 'c' | 'l' | 'v' | 'i' => {
            let key = |t: &String| kv(t).is_some_and(|(k, _)| is_main_key(name, &k.to_lowercase()));
            value = Some(end).filter(|&i| bare(i)).or(toks.iter().position(key));
        }
        'e' | 'g' if end == 5 && !word(5) => value = Some(5).filter(|&i| bare(i)),
        'f' | 'h' if bare(3) && word(3) && !toks[3].to_lowercase().starts_with("poly") => {
            model = Some(3);
            value = Some(4).filter(|&i| bare(i));
        }
        _ => {}
    }
    // of a source everything up to the first `key=` is its value
    let until = match (letter, value) {
        ('v' | 'i', Some(v)) if bare(v) => {
            (v..toks.len()).find(|&i| !bare(i)).unwrap_or(toks.len())
        }
        (_, v) => v.map_or(0, |v| v + 1),
    };
    let coil = letter == 'k';
    let kinds: Vec<char> = (0..toks.len())
        .map(|i| match i {
            0 => 'n',
            _ if value.is_some_and(|v| (v..until).contains(&i)) => ['k', 'v'][bare(i) as usize],
            _ if nodes.contains(&i) || (coil && value.is_some_and(|v| i < v)) => 'o',
            _ if model == Some(i) => 'm',
            _ if !bare(i) => 'p',
            _ => '-',
        })
        .collect();
    kinds.into_iter().zip(toks).collect()
}

/// `name=value` of each assignment in `text`, if it is nothing but assignments.
fn assignments(text: &str) -> Option<Vec<String>> {
    let all = |t: &str| t.replace([' ', '\t', ','], "");
    let given = split_assignments(text).into_iter();
    let given: Vec<String> = given.map(|(k, v)| format!("{k}={v}")).collect();
    (all(&given.concat()) == all(text)).then_some(given)
}

/// The words of a card with a dot; of a `.param` its assignments, no words if it has more.
fn card_words(card: &str, toks: Vec<String>) -> Vec<(char, String)> {
    let word = toks[0].to_lowercase();
    if !word.starts_with(".param") {
        return toks.into_iter().map(|t| ('-', t)).collect();
    }
    let name = [('-', toks[0].clone())];
    match assignments(&card.trim_start()[word.len()..]) {
        Some(given) => (name.into_iter())
            .chain(given.into_iter().map(|t| ('p', t)))
            .collect(),
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cut(deck: &[u8]) -> Pieces {
        let mut o = FrontOptions::default();
        o.swaps.text = Some(deck.into());
        pieces(Path::new("no/such/a.cir"), &o).unwrap()
    }

    #[test]
    fn words_of_every_letter() {
        for (card, kinds) in [
            ("R1 a b 1k tc=1m noiseless", "noovp-"),
            ("C1 a b C=1n rser=1", "nookp"),
            ("K1 L1 L2 0.9", "noov"),
            ("V1 a 0 DC 5 AC 1 Rser=1 noiseless", "noovvvvp-"),
            ("V1 a 0 dc=5 Rser=1", "nookp"),
            ("V1 a 0 PWL file=x.txt", "noovp"),
            ("I1 a 0 SINE (0 1 1k)", "noovv"),
            ("D1 a 0 DX 2 temp=30", "noom-p"),
            ("Q1 c b 0 QX", "nooom"),
            ("M1 d g 0 0 MX W=1u", "noooomp"),
            ("X1 a 0 S params: r=1", "noom-p"),
            ("S1 a 0 c 0 SX", "noooom"),
            ("E1 a 0 c 0 10", "noooov"),
            ("E1 a 0 value={V(c)}", "noop"),
            ("F1 a 0 V1 2", "noomv"),
            ("F1 a 0 POLY(1) V1 0 2", "noo----"),
            ("B1 a 0 V=V(c) + 1 tc=1", "noopp"),
            ("T1 a 0 b 0 Z0=50 Td=1n", "noooopp"),
        ] {
            let deck = format!(
                "t\n.model DX D\n.model QX NPN\n.model MX NMOS\n.model SX SW\n.subckt S p n\n\
                 R1 p n 1\n.ends\n{card}\n.end\n"
            );
            let p = cut(deck.as_bytes());
            let w = &p.pieces[p.pieces.len() - 3].words;
            let got: String = w.iter().map(|w| w.0).collect();
            let joined = w.iter().map(|w| w.1.as_str()).collect::<Vec<_>>().join(" ");
            assert_eq!((got.as_str(), joined.as_str()), (kinds, card));
        }
    }

    #[test]
    fn a_machine_is_no_part() {
        let deck = "t\n.machine 1u\n.state a 0\n.output (o) state\n.endmachine\nR1 o 0 1\n.end\n";
        let p = cut(deck.as_bytes());
        let words = p.pieces.iter().filter_map(|p| p.words.first());
        let parts: Vec<_> = words.filter(|w| w.0 != '-').map(|w| &w.1[..]).collect();
        assert_eq!((parts, p.nodes), (vec!["R1"], vec!["o".into(), "0".into()]));
    }

    #[test]
    fn the_pieces_are_the_deck() {
        let deck = "board \u{e9}\r\n\r\n* a\r\nR1 a 0 ; one\n+ 1k $ two\r\n* three\n+ tc=1\n* four\n\
                    .param x=1 y = {x + 1}\n.param f(x) 1\n.subckt S p\nR1 p 0 1\n.ends\nX1 a S\n\
                    .tran 1\n.END\nR9 a 0 1";
        for (bytes, encoding) in [
            (deck.as_bytes().to_vec(), "utf-8"),
            (encode(deck, "latin-1"), "latin-1"),
            (encode(deck, "utf-16le-bom"), "utf-16le-bom"),
            (encode(deck, "utf-16be-bom"), "utf-16be-bom"),
        ] {
            let p = cut(&bytes);
            let back: String = p.pieces.iter().map(|p| p.text.as_str()).collect();
            assert_eq!((back.as_str(), p.encoding), (deck, encoding));
            assert_eq!(encode(&back, p.encoding), bytes);
            let first: Vec<_> = (p.pieces.iter())
                .filter_map(|p| Some(p.words.first()?.1.as_str()))
                .collect();
            assert_eq!(first, ["R1", ".param", "X1", ".tran"]);
            let r = &p.pieces[2];
            assert_eq!(r.text, "R1 a 0 ; one\n+ 1k $ two\r\n* three\n+ tc=1\n");
            assert_eq!((r.beside.as_str(), r.below.len()), ("; one", 2));
            assert_eq!(p.pieces.last().unwrap().text, ".END\nR9 a 0 1");
        }
        for deck in ["", "t", "t\n", "t\nR1 a 0 1", "t\n.end"] {
            let back: String = cut(deck.as_bytes())
                .pieces
                .iter()
                .map(|p| p.text.as_str())
                .collect();
            assert_eq!(back, deck);
        }
        assert!(pieces(Path::new("no/such/a.cir"), &FrontOptions::default()).is_err());
    }
}

//! A deck with test networks at its ports (`fastspice emc`): parts move to other nodes, cards are
//! added or taken out, and the deck gets another analysis. Everything else stays as it is.
//!
//! Only parts at the top level can move. A part that reaches a moved node by an expression
//! (`B1 a 0 V=V(vin)`) is refused: the text says nothing about which side is meant.

use std::path::Path;

use fs_ir::SrcLoc;

use super::Typed;
use crate::diag::Diags;
use crate::elab::{expand_node_groups, is_valueish};
use crate::lex::{kv, split_tokens};
use crate::library::{Lib, Loader, canonical, model_at};
use crate::source::{decode, physical_lines};
use crate::vary::VaryError;
use crate::{FrontOptions, Severity};

/// A part at the top level of a deck.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    /// Lower case.
    pub name: String,
    /// Its nodes in the order of the card, lower case; `gnd` is `0`.
    pub nodes: Vec<String>,
    /// Of a subcircuit: the names of its pins, in the same order; empty when it is not known.
    pub ports: Vec<String>,
    /// The card.
    pub text: String,
}

impl Part {
    /// Of a V source: all of its card but the value and the waveform (`Rser=`, `Cpar=`, `AC 1`), a blank before
    /// each, for a card with another value.
    pub fn beside_value(&self) -> String {
        let toks = tokens(&self.text);
        let mut out = String::new();
        let mut ac = 0;
        for t in toks.iter().skip(3) {
            let low = t.to_lowercase();
            let keep = match kv(&low) {
                Some((k, _)) => !["dc", "wavefile", "chan", "table", "tbl"].contains(&k),
                None => low == "ac" || low == "noiseless" || (ac > 0 && is_valueish(t)),
            };
            // `AC` has up to two numbers behind it
            ac = if low == "ac" {
                2
            } else if keep && ac > 0 {
                ac - 1
            } else {
                0
            };
            if keep {
                out = out + " " + t;
            }
        }
        out
    }
}

/// What a test plan needs to know of a deck.
#[derive(Clone, Debug, Default)]
pub struct Top {
    pub parts: Vec<Part>,
    /// The text after `.tran` of the last such card.
    pub tran: Option<String>,
    /// The deck has `.step`, or a `.dc`/`.temp` list that makes several runs.
    pub step: bool,
    /// Lower-case names of the global `.param`s.
    pub params: Vec<String>,
}

/// The changes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rewire {
    /// Parts that move, and (old node, new node).
    pub outside: Vec<String>,
    pub nodes: Vec<(String, String)>,
    /// More parts that move, each with its own (old node, new node).
    pub series: Vec<(String, Vec<(String, String)>)>,
    /// Parts that are taken out.
    pub remove: Vec<String>,
    /// Part and its other model.
    pub models: Vec<(String, String)>,
    /// Cards at the end of the deck. A text of several lines is written as it is.
    pub add: Vec<String>,
    /// The command that asks, for the comments in the new deck; `None`: `emc`.
    pub command: Option<&'static str>,
}

/// The analysis cards and what belongs to them: the new deck has its own. A test compares this
/// list and [`KEEP`] with the cards `elab.rs` knows. Those behind the empty line are cards that
/// `elab.rs` refuses.
const DROP: [&str; 27] = [
    "tran", "ac", "op", "dc", "noise", "tf", "four", "fourier", "fra", "hb", "loopgain", "net",
    "lin", "sp", "save", "print", "meas", "measure", "savebias", "wave", "pop", //
    "fft", "disto", "sens", "pss", "probe", "plot",
];

/// The other cards of `elab.rs`: they belong to the board.
#[cfg(test)]
const KEEP: [&str; 10] = [
    "options",
    "option",
    "opt",
    "opts",
    "temp",
    "step",
    "softstart",
    "title",
    "heat",
    "scale",
];

fn lower(node: &str) -> String {
    match node.to_lowercase() {
        n if n == "gnd" => "0".into(),
        n => n,
    }
}

/// The places of the nodes on the card `toks` of the part `name`.
pub(super) fn node_places(
    lib: &Lib,
    name: &str,
    toks: &[String],
) -> Result<std::ops::Range<usize>, String> {
    let bare = |n: usize| {
        let end = (1..toks.len().min(n + 1)).find(|&i| kv(&toks[i]).is_some());
        1..end.unwrap_or(toks.len().min(n + 1))
    };
    Ok(match name.chars().next().unwrap_or(' ') {
        'k' => 1..1,
        'w' if toks
            .iter()
            .any(|t| kv(t).is_some_and(|(k, _)| k.eq_ignore_ascii_case("n"))) =>
        {
            return Err("a multi-wire line has its nodes in groups".into());
        }
        'd' | 'j' | 'z' | 's' | 'm' | 'q' | 'x' => 1..model_at(lib, name, toks)?,
        't' | 'o' => bare(4),
        'e' | 'g' => {
            let word = |t: &String| {
                let l = t.to_ascii_lowercase();
                ["value", "table", "laplace", "poly", "freq", "chebyshev"]
                    .iter()
                    .any(|k| l.starts_with(k))
            };
            match toks.get(3) {
                Some(t) if word(t) || kv(t).is_some() => 1..3,
                _ => bare(4),
            }
        }
        'a' => bare(8),
        _ => bare(2),
    })
}

pub(super) fn tokens(card: &str) -> Vec<String> {
    // the brackets behind the nodes are not a group of nodes: `V1 a 0 SINE (0 1 1k)`
    let most = match card.trim_start().as_bytes().first().unwrap_or(&b' ') | 0x20 {
        b'r' | b'c' | b'l' | b'v' | b'i' | b'd' | b'b' | b'f' | b'h' | b'w' => 2,
        b'e' | b'g' | b's' | b't' | b'o' => 4,
        _ => usize::MAX,
    };
    match expand_node_groups(card, most) {
        Some(t) => split_tokens(&t),
        None => split_tokens(card),
    }
}

/// `text` reads the voltage of `node` in an expression.
fn reads(text: &str, node: &str) -> bool {
    let t: String = (text.to_lowercase().chars())
        .filter(|c| !c.is_whitespace())
        .collect();
    t.match_indices("v(").any(|(i, _)| {
        let inner = t[i + 2..].split(')').next().unwrap_or("");
        inner.split(',').any(|n| n == node)
    })
}

/// Loads the deck and hands it to `f`. A deck the loader finds errors in is refused.
fn with<T>(
    path: &Path,
    opts: &FrontOptions,
    f: impl FnOnce(&Loader<'_>) -> Result<T, VaryError>,
) -> Result<T, VaryError> {
    let mut diags = Diags::default();
    let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let mut loader = Loader::new(opts, &mut diags, &dir);
    (loader.load_deck(path)).map_err(|e| VaryError(vec![format!("{}: {e}", path.display())]))?;
    let r = f(&loader);
    drop(loader);
    let bad: Vec<String> = (diags.list.iter())
        .filter(|d| d.severity >= Severity::Unsupported)
        .map(|d| d.message.clone())
        .collect();
    if !bad.is_empty() {
        return Err(VaryError(bad));
    }
    r
}

/// The parts and the analysis of the deck at `path`.
pub fn top(path: &Path, opts: &FrontOptions) -> Result<Top, VaryError> {
    with(path, opts, |loader| {
        let lib = &loader.lib;
        let scope = &lib.scopes[0];
        let parts = (scope.elems.iter())
            .filter_map(|c| {
                let toks = tokens(&c.text);
                let name = toks.first()?.to_lowercase();
                let nodes = node_places(lib, &name, &toks).unwrap_or(1..1);
                let sub = (toks.get(nodes.end).filter(|_| name.starts_with('x')))
                    .and_then(|m| scope.subckts.get(&m.to_lowercase()));
                Some(Part {
                    ports: sub.map_or(Vec::new(), |&i| lib.scopes[i].ports.clone()),
                    nodes: toks[nodes].iter().map(|n| lower(n)).collect(),
                    name,
                    text: c.text.clone(),
                })
            })
            .collect();
        let of = |w: &str| lib.directives.iter().rfind(|d| d.word == w);
        let list = |w: &str| of(w).is_some_and(|d| d.rest.split_whitespace().count() > 1);
        Ok(Top {
            parts,
            tran: of("tran").map(|d| d.rest.clone()),
            step: of("step").is_some() || list("temp"),
            params: scope.params.keys().map(|k| k.to_lowercase()).collect(),
        })
    })
}

/// The deck at `path` with the changes `r`; `note` becomes a comment below the title.
pub fn rewire(
    path: &Path,
    opts: &FrontOptions,
    r: &Rewire,
    note: &str,
) -> Result<Vec<u8>, VaryError> {
    let opts = &opts.netlisted(path);
    let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    with(path, opts, |loader| {
        let mut t = Typed {
            lib: &loader.lib,
            files: loader.splits(),
            cards: Default::default(),
            tail: r.add.clone(),
        };
        let mut errors = Vec::new();
        let by = r.command.unwrap_or("emc");
        let gone = |loc: SrcLoc, what: &str| {
            let what: String = what.chars().take(60).collect();
            ((loc.file, loc.line), format!("* {by}: without {what}"))
        };
        for d in &loader.lib.directives {
            if DROP.contains(&d.word.as_str()) {
                t.cards.extend([gone(d.loc, &d.text)]);
            }
        }
        for n in &r.remove {
            match t.elem(&n.to_lowercase()) {
                Some((loc, _)) => t.cards.extend([gone(loc, n)]),
                None => errors.push(format!("{n}: there is no such part at the top level")),
            }
        }
        for (n, model) in &r.models {
            let done = (t.elem(&n.to_lowercase()))
                .ok_or("there is no such part at the top level".to_string())
                .and_then(|(loc, mut toks)| {
                    let at = model_at(t.lib, &n.to_lowercase(), &toks)?;
                    toks[at].clone_from(model);
                    t.cards.insert((loc.file, loc.line), toks.join(" "));
                    Ok(())
                });
            if let Err(m) = done {
                errors.push(format!("{n}: {m}"));
            }
        }
        let outside = r.outside.iter().map(|n| (n, &r.nodes));
        for (n, nodes) in outside.chain(r.series.iter().map(|(n, m)| (n, m))) {
            if let Err(m) = t.move_part(&n.to_lowercase(), nodes) {
                errors.push(format!("{n}: {m}"));
            }
        }
        if !errors.is_empty() {
            return Err(VaryError(errors));
        }
        t.text(path, opts, &dir, note)
    })
}

/// `said` names a line of the deck `made` by [`rewire`] from the one at `path`: the same with the line of that
/// one. A card that is changed or added is only in `made`, one of a schematic too, and is called so.
pub fn at_home(said: &str, path: &Path, opts: &FrontOptions, made: &[u8]) -> String {
    let name = canonical(path).display().to_string();
    let place = said.split_once(&format!("{name}:"));
    // (not the end of the path of an include)
    let Some((before, rest)) = place.filter(|p| p.0.is_empty() || p.0.ends_with(' ')) else {
        return said.into();
    };
    let (n, rest) = rest.split_at(rest.bytes().take_while(u8::is_ascii_digit).count());
    let text = opts.swaps.text.as_ref();
    let user = text.map_or_else(|| std::fs::read(path).unwrap_or_default(), |t| t.to_vec());
    let user = decode(&user).0;
    let user: Vec<&str> = physical_lines(&user).collect();
    // the lines that both have are in the same order
    let (mut line, mut at) = (None, 0);
    for l in physical_lines(&decode(made).0).take(n.parse().unwrap_or(0)) {
        line = (at..user.len()).find(|&i| user[i] == l).map(|i| i + 1);
        at = line.unwrap_or(at);
    }
    match line {
        Some(k) => format!("{before}{name}:{k}{rest}"),
        None => format!("{before}{name} (line {n} of the deck made from it){rest}"),
    }
}

impl Typed<'_> {
    fn move_part(&mut self, name: &str, nodes: &[(String, String)]) -> Result<(), String> {
        let (loc, mut toks) = (self.elem(name)).ok_or("there is no such part at the top level")?;
        // a card that is changed already (another model)
        if let Some(c) = self.cards.get(&(loc.file, loc.line)) {
            toks = split_tokens(c);
        }
        let at = node_places(self.lib, name, &toks)?;
        if let Some((n, _)) = (nodes.iter()).find(|(n, _)| {
            (toks.iter().enumerate()).any(|(i, t)| !at.contains(&i) && reads(t, &lower(n)))
        }) {
            return Err(format!(
                "its expression reads V({n}), and whether that is the board's side of the test \
                 network or the outer one cannot be seen from the card; measure at a node of its own"
            ));
        }
        let mut hit = false;
        for t in &mut toks[at] {
            if let Some((_, new)) = nodes.iter().find(|(old, _)| lower(old) == lower(t)) {
                t.clone_from(new);
                hit = true;
            }
        }
        if !hit {
            let all: Vec<&str> = nodes.iter().map(|n| n.0.as_str()).collect();
            return Err(format!("it is not connected to {}", all.join(" or ")));
        }
        self.cards.insert((loc.file, loc.line), toks.join(" "));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DECK: &str = "* board\n\
        V1 vin 0 24 ; supply\n\
        R1 VIN a 1k\n\
        X1 a 0 vin load\n\
        E1 b 0 vin 0 2\n\
        B1 c 0 V=2*V( vin )\n\
        .subckt load p n s\nR1 p n 1k\nR2 s n 1k\n.ends\n\
        .param k=1\n\
        .tran 0 5m 0 1u startup\n\
        .meas m max V(a)\n\
        .end\n";

    /// A card added to `elab.rs` has to be named here too: one of another analysis that stays in
    /// the deck of a test stops it or changes what it does.
    #[test]
    fn every_card_is_known() {
        let elab = include_str!("../elab.rs");
        let at = elab.find("    fn directive(&mut self").unwrap();
        let body = &elab[at..];
        let body = &body[..body.find("\n    }\n").unwrap()];
        // the arms of its first `match`
        let arms = (body.lines())
            .filter(|l| l.starts_with("            \"") && l.contains("=>"))
            .flat_map(|l| l.split("=>").next().unwrap().split('"').skip(1).step_by(2));
        let mut cards: Vec<&str> = arms.collect();
        assert!(cards.len() > 20, "{cards:?}");
        for c in &cards {
            assert!(
                DROP.contains(c) != KEEP.contains(c),
                ".{c}: is it an analysis card (DROP) or one of the board (KEEP)?"
            );
        }
        // nothing in the lists that is gone from elab.rs
        cards.sort_unstable();
        for c in DROP[..21].iter().chain(&KEEP) {
            assert!(cards.binary_search(c).is_ok(), "{c}");
        }
    }

    #[test]
    fn a_source_keeps_what_is_not_its_value() {
        let of = |rest: &str| {
            let text = format!("Vd d 0 {rest}");
            let (name, nodes) = ("vd".into(), vec!["d".into(), "0".into()]);
            let p = Part {
                name,
                nodes,
                ports: Vec::new(),
                text,
            };
            p.beside_value()
        };
        assert_eq!(of("0"), "");
        assert_eq!(of("0 Rser=40"), " Rser=40");
        assert_eq!(
            of("PULSE(0 1 0 1n 1n 5n 10n) AC 1 90 rser={r} Cpar = 2p"),
            " AC 1 90 rser={r} Cpar=2p"
        );
        assert_eq!(of("PULSE 0 1 0 1n AC 1 Rser=40"), " AC 1 Rser=40");
        assert_eq!(of("AC 1 0 5"), " AC 1 0");
        assert_eq!(of("DC 1 AC"), " AC");
        assert_eq!(of("dc=1 wavefile=\"a b.wav\" chan=1 Rser=1"), " Rser=1");
        assert_eq!(of("SINE (0 1 1k) noiseless"), " noiseless");
    }

    fn opts() -> FrontOptions {
        let mut o = FrontOptions::default();
        o.swaps.text = Some(DECK.as_bytes().into());
        o
    }

    fn wired(r: Rewire) -> Result<String, VaryError> {
        rewire(Path::new("no/such/board.cir"), &opts(), &r, "test")
            .map(|b| String::from_utf8(b).unwrap())
    }

    /// The deck of a test has other lines: a comment at the top, cards in one line, cards at the end.
    #[test]
    fn a_line_goes_back_to_the_deck_of_the_user() {
        let deck = "* board\nV1 vin 0\n+ 24\n+ Rser=1\nR1 vin a 1k\n\n.tran 1\nR2 a 0 1k\nD1 a 0 NO\n.end\n";
        let mut o = opts();
        o.swaps.text = Some(deck.as_bytes().into());
        let r = Rewire {
            nodes: vec![("vin".into(), "far".into())],
            outside: vec!["V1".into()],
            remove: vec!["R2".into()],
            add: vec!["R9 vin far 1".into()],
            ..Rewire::default()
        };
        let path = Path::new("no/such/board.cir");
        let made = rewire(path, &o, &r, "test").unwrap();
        let text = String::from_utf8(made.clone()).unwrap();
        for (card, want) in [
            ("V1 far", " (line 3 of the deck made from it): x"),
            ("R1 ", ":5: x"),
            ("D1 ", ":9: x"),
            ("R9 ", " (line 9 of the deck made from it): x"),
        ] {
            let n = 1 + text.lines().position(|l| l.starts_with(card)).unwrap();
            let said = format!("key at no/such/board.cir:{n}: x");
            let want = format!("key at no/such/board.cir{want}");
            assert_eq!(at_home(&said, path, &o, &made), want, "{text}");
        }
        let other = "key at of/no/such/board.cir:3: x";
        assert_eq!(at_home(other, path, &o, &made), other);
    }

    #[test]
    fn what_the_deck_has() {
        let t = top(Path::new("no/such/board.cir"), &opts()).unwrap();
        let nodes = |n: &str| {
            t.parts
                .iter()
                .find(|p| p.name == n)
                .unwrap()
                .nodes
                .join(" ")
        };
        assert_eq!(nodes("v1"), "vin 0");
        assert_eq!(nodes("x1"), "a 0 vin");
        assert_eq!(nodes("e1"), "b 0 vin 0");
        let x1 = t.parts.iter().find(|p| p.name == "x1").unwrap();
        assert_eq!(x1.ports, ["p", "n", "s"]);
        assert_eq!(nodes("b1"), "c 0");
        assert_eq!(t.tran.as_deref(), Some("0 5m 0 1u startup"));
        assert!(!t.step && t.params == ["k"]);
    }

    #[test]
    fn parts_move_and_the_analysis_goes() {
        let nodes = vec![("vin".to_string(), "vin_emc".to_string())];
        let d = wired(Rewire {
            outside: vec!["V1".into(), "X1".into(), "e1".into()],
            nodes: nodes.clone(),
            remove: vec!["R1".into()],
            add: vec![
                "Lemc vin_emc vin 1u".into(),
                ".subckt q a\nR1 a 0 1\n.ends".into(),
            ],
            series: vec![("B1".into(), vec![("c".into(), "c_new".into())])],
            ..Rewire::default()
        })
        .unwrap();
        for has in [
            "B1 c_new 0 V=2*V( vin )",
            "V1 vin_emc 0 24",
            "X1 a 0 vin_emc load",
            "E1 b 0 vin_emc 0 2",
            "* emc: without R1",
            "* emc: without .tran",
            "* emc: without .meas",
            "\nLemc vin_emc vin 1u\n.subckt q a\nR1 a 0 1\n.ends\n.end",
        ] {
            assert!(d.contains(has), "{has}\n{d}");
        }
        for (part, why) in [
            ("B1", "expression reads V(vin)"),
            ("Q7", "no such part"),
            ("X1.R2", "no such part"),
        ] {
            let e = wired(Rewire {
                outside: vec![part.into()],
                nodes: nodes.clone(),
                ..Rewire::default()
            });
            assert!(e.unwrap_err().to_string().contains(why), "{part}");
        }
    }
}

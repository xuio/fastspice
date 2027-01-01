//! A run written as a deck of its own (`fastspice tol --deck`): the text of the deck
//! with the run's values typed in, for LTspice or for a circuit to go on with.
//!
//! Only the cards that change are written anew, everything else stays as it is, comments too. A
//! card in an included file cannot be changed there, so that file is written into the deck in
//! the place of its `.inc` or `.lib` card. A parameter of the model of one part
//! ([`Slot::Copy`]) becomes a model of its own, `.model NEW ako:OLD (IS=...)`.
//!
//! Parts inside subcircuits are refused: their card stands for every instance.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use fs_ir::SrcLoc;

use crate::FrontOptions;
use crate::diag::Diags;
use crate::lex::{kv, split_tokens};
use crate::library::{self, Lib, Loader, model_at};
use crate::source::{self, SplitFile};
pub mod pieces;
pub mod rewire;

use crate::vary::{Catalog, Op, Resolved, Slot, VaryError, glob, is_main_key, new_text};

/// The deck at `path` with the values `set` (all of them [`Op::Set`]) and the parts of
/// [`FrontOptions::swaps`]. `catalog` is that of the deck with these parts. `note` becomes a
/// comment below the title. The new deck finds its files from the folder of the old one.
pub fn deck(
    path: &Path,
    opts: &FrontOptions,
    set: &Resolved,
    catalog: &Catalog,
    note: &str,
) -> Result<Vec<u8>, VaryError> {
    let opts = &opts.netlisted(path);
    let io = |p: &Path, e: std::io::Error| VaryError(vec![format!("{}: {e}", p.display())]);
    let mut diags = Diags::default();
    let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let mut loader = Loader::new(opts, &mut diags, &dir);
    loader.load_deck(path).map_err(|e| io(path, e))?;
    loader.swap();
    let files = loader.splits();
    let mut t = Typed {
        lib: &loader.lib,
        files,
        cards: BTreeMap::new(),
        tail: Vec::new(),
    };
    for f in &opts.swaps.files {
        let target = f.to_string_lossy();
        let found = t.resolved(&target, 0).unwrap_or(f.clone());
        t.tail.push(format!(".lib \"{}\"", from_dir(&found, &dir)));
    }
    let errors = t.apply(opts, set, catalog);
    if !errors.is_empty() {
        return Err(VaryError(errors));
    }
    t.text(path, opts, &dir, note)
}

/// `text` in the encoding the deck had.
pub fn encode(text: &str, encoding: &str) -> Vec<u8> {
    let wide = |f: fn(u16) -> [u8; 2]| text.encode_utf16().flat_map(f).collect::<Vec<u8>>();
    match encoding {
        "utf-16le-bom" => [vec![0xff, 0xfe], wide(u16::to_le_bytes)].concat(),
        "utf-16le" => wide(u16::to_le_bytes),
        "utf-16be-bom" => [vec![0xfe, 0xff], wide(u16::to_be_bytes)].concat(),
        "utf-8-bom" => [&[0xef, 0xbb, 0xbf], text.as_bytes()].concat(),
        "latin-1" if text.chars().all(|c| (c as u32) < 256) => {
            text.chars().map(|c| c as u8).collect()
        }
        _ => text.as_bytes().to_vec(),
    }
}

/// `p` as a card of a deck in `dir` names it.
fn from_dir(p: &Path, dir: &Path) -> String {
    // `a.cir` alone is in the folder ``
    let dir = Some(dir).filter(|d| !d.as_os_str().is_empty());
    let base = library::canonical(dir.unwrap_or(Path::new(".")));
    let full = library::canonical(p);
    (full.strip_prefix(&base).unwrap_or(&full))
        .to_string_lossy()
        .into_owned()
}

struct Typed<'a> {
    lib: &'a Lib,
    files: HashMap<u32, std::sync::Arc<SplitFile>>,
    /// (file, line) -> the new text of the card there.
    cards: BTreeMap<(u32, u32), String>,
    /// Cards at the end of the deck.
    tail: Vec<String>,
}

impl Typed<'_> {
    /// The whole deck as it is now, with the comment `note` below its title.
    fn text(
        &self,
        path: &Path,
        opts: &FrontOptions,
        dir: &Path,
        note: &str,
    ) -> Result<Vec<u8>, VaryError> {
        let raw = match &opts.swaps.text {
            Some(t) => t.to_vec(),
            None => std::fs::read(path)
                .map_err(|e| VaryError(vec![format!("{}: {e}", path.display())]))?,
        };
        let (text, encoding) = source::decode(&raw);
        let (mut lines, _) = self
            .file(0, &text, dir, None)
            .map_err(|e| VaryError(vec![e]))?;
        lines.insert(1.min(lines.len()), format!("* {note}"));
        let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
        Ok(encode(&lines.join(end), encoding))
    }

    /// Where the loader found the file `target` of a card in file `from`.
    fn resolved(&self, target: &str, from: u32) -> Option<PathBuf> {
        let from = &self.lib.files[from as usize].path;
        (self.lib.resolved.iter())
            .find(|(t, f, r)| t == target && f == from && r.is_some())
            .and_then(|r| r.2.clone())
    }

    /// The text of the card at `loc` as it is now.
    fn card(&self, loc: SrcLoc) -> Option<String> {
        if let Some(t) = self.cards.get(&(loc.file, loc.line)) {
            return Some(t.clone());
        }
        let f = self.files.get(&loc.file)?;
        (f.cards.iter().find(|c| c.line == loc.line)).map(|c| c.text.clone())
    }

    /// Changes the cards; the values that cannot be typed in, with the reason.
    fn apply(&mut self, opts: &FrontOptions, set: &Resolved, cat: &Catalog) -> Vec<String> {
        let mut errors = Vec::new();
        // element -> its tokens and place
        let mut elems: BTreeMap<String, (SrcLoc, Vec<String>)> = BTreeMap::new();
        for s in &opts.swaps.parts {
            if let Some(e) = self.elem(&s.elem.trim().to_lowercase()) {
                elems.insert(s.elem.trim().to_lowercase(), e);
            }
        }
        // element -> the parameters of its own model
        let mut own: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for (slot, ops) in set.slots() {
            debug_assert!(matches!(ops.first(), Some(Op::Set(_))));
            let r = new_text(ops, 0.0).and_then(|v| match slot {
                Slot::Param(n) => self.param(n, &v),
                Slot::Temp => {
                    self.temp(&v);
                    Ok(())
                }
                Slot::Model(n, k) => self.model(n, k, &v),
                Slot::Part(n) => self.part(n, &v),
                Slot::Main(n) | Slot::Inst(n, _) | Slot::Copy(n, _) => {
                    if !elems.contains_key(n) {
                        let e = self.elem(n).ok_or(
                            "this part is inside a subcircuit, and its card there stands for \
                             every instance; only parts at the top level can be written",
                        )?;
                        elems.insert(n.clone(), e);
                    }
                    let toks = &mut elems.get_mut(n).expect("inserted").1;
                    match slot {
                        Slot::Main(_) => set_main(n, toks, &v),
                        Slot::Inst(_, k) => {
                            set_key(toks, k, &v, model_at(self.lib, n, toks).ok());
                            Ok(())
                        }
                        _ => {
                            own.entry(n).or_default().push(format!("{}={v}", key(slot)));
                            Ok(())
                        }
                    }
                }
            });
            if let Err(m) = r {
                errors.push(format!("{slot}: {m}"));
            }
        }
        for (n, params) in own {
            let toks = &mut elems.get_mut(n).expect("inserted with its values").1;
            if let Err(m) = self.own_model(n, toks, &params, cat) {
                errors.push(format!("{n}: {m}"));
            }
        }
        for (_, (loc, toks)) in elems {
            self.cards.insert((loc.file, loc.line), toks.join(" "));
        }
        errors
    }

    /// The first element `name` at the top level: its place and tokens.
    fn elem(&self, name: &str) -> Option<(SrcLoc, Vec<String>)> {
        self.lib.scopes[0].elems.iter().find_map(|c| {
            let toks = match crate::elab::expand_node_groups(&c.text, usize::MAX) {
                Some(t) => split_tokens(&t),
                None => split_tokens(&c.text),
            };
            (toks.first()?.eq_ignore_ascii_case(name)).then_some((c.loc, toks))
        })
    }

    /// The line of a place with the part number `v`.
    fn part(&mut self, name: &str, v: &str) -> Result<(), String> {
        let place = (self.lib.places.iter().find(|p| p.name == name)).ok_or("no such place")?;
        let (loc, _) = self.elem(name).ok_or("the deck has no such line")?;
        let chosen = place.card(v)?;
        let text = chosen.map_or_else(|| format!("* {name}: open"), |c| c.text.clone());
        self.cards.insert((loc.file, loc.line), text);
        if chosen.is_none() {
            self.unscale(name);
        }
        Ok(())
    }

    /// Takes the open place `name` out of the `.scale` cards, which may name only what is there.
    fn unscale(&mut self, name: &str) {
        let names = |pat: &str, x: &str| {
            let (pat, x) = (pat.to_lowercase(), x.to_lowercase());
            glob(&pat, &x) || glob(&pat, &x.replace("x\u{a7}", ""))
        };
        for d in self.lib.directives.iter().filter(|d| d.word == "scale") {
            // a card that lost all its names is a comment by now
            let Some(old) = self.card(d.loc).filter(|t| !t.starts_with('*')) else {
                continue;
            };
            let there = |pat: &str| {
                self.lib.scopes[0].elems.iter().any(|c| {
                    let x = split_tokens(&c.text).swap_remove(0);
                    let open = self.card(c.loc).is_some_and(|t| t.starts_with('*'));
                    x.starts_with(['x', 'X']) && !open && names(pat, &x)
                })
            };
            let mut toks = split_tokens(&old);
            toks.retain(|t| kv(t).is_some() || !names(t, name) || there(t));
            let none = !toks.iter().skip(1).any(|t| kv(t).is_none());
            let new = if none {
                format!("* {old}")
            } else {
                toks.join(" ")
            };
            self.cards.insert((d.loc.file, d.loc.line), new);
        }
    }

    fn param(&mut self, name: &str, v: &str) -> Result<(), String> {
        let def = (self.lib.scopes[0].params.get(name)).ok_or("the deck has no .param card")?;
        let old = self.card(def.loc).unwrap_or_default();
        let at = assigned(&old, name).find(|&at| old[at..].starts_with(&def.text));
        let at = at.ok_or("its value is not found on the .param card")?;
        let new = format!("{}{v}{}", &old[..at], &old[at + def.text.len()..]);
        self.cards.insert((def.loc.file, def.loc.line), new);
        Ok(())
    }

    /// `.temp`: the deck's last such card, or a new one.
    fn temp(&mut self, v: &str) {
        let new = format!(".temp {v}");
        let is = |t: &str| {
            t.split_whitespace()
                .next()
                .is_some_and(|w| w.eq_ignore_ascii_case(".temp"))
        };
        let last = (self.files.get(&0)).and_then(|f| f.cards.iter().rfind(|c| is(&c.text)));
        match last.map(|c| c.line) {
            Some(line) => {
                self.cards.insert((0, line), new);
            }
            None => self.tail.push(new),
        }
    }

    fn model(&mut self, name: &str, key: &str, v: &str) -> Result<(), String> {
        let defs = (self.lib.scopes[0].model_defs.get(name)).ok_or(
            "this model is inside a subcircuit, and its card there stands for every instance; \
             only models at the top level can be written",
        )?;
        for def in defs.iter().rev().map(|&i| &self.lib.models[i]) {
            let old = self.card(def.loc).unwrap_or_default();
            let new = if let Some(at) = assigned(&old, key).last() {
                format!("{}{v}{}", &old[..at], &old[at + value_len(&old[at..])..])
            } else if def.ako.is_some() {
                let end = old.trim_end();
                match end.strip_suffix(')') {
                    Some(t) => format!("{t} {key}={v})"),
                    None => format!("{end} {key}={v}"),
                }
            } else {
                continue;
            };
            self.cards.insert((def.loc.file, def.loc.line), new);
            return Ok(());
        }
        Err("its value is not found on the .model card".into())
    }

    /// A model of its own for the element `name`, made from the one it has.
    fn own_model(
        &mut self,
        name: &str,
        toks: &mut [String],
        params: &[String],
        cat: &Catalog,
    ) -> Result<(), String> {
        let at = model_at(self.lib, name, toks)?;
        let base = (cat.elems.iter().find(|e| e.name == name))
            .and_then(|e| Some(cat.models[e.model?].name.clone()))
            .ok_or("it has no model")?;
        let scope = &self.lib.scopes[0];
        let kind = (scope.model_defs.get(&base).and_then(|d| d.last()))
            .map_or("", |&i| self.lib.models[i].type_name.as_str());
        let mut new = format!("{base}_{name}");
        while scope.model_defs.contains_key(&new) || scope.subckts.contains_key(&new) {
            new.push('_');
        }
        let kind = kind.to_uppercase();
        (self.tail).push(format!(
            ".model {new} ako:{base} {kind}({})",
            params.join(" ")
        ));
        toks[at] = new;
        Ok(())
    }

    /// The lines of file `id` with the changed cards, and whether anything in it changed.
    /// `inside`: it is written into the deck in the place of a card (`Some(true)`: of a `.lib`
    /// card, whose file gives definitions only).
    fn file(
        &self,
        id: u32,
        text: &str,
        dir: &Path,
        inside: Option<bool>,
    ) -> Result<(Vec<String>, bool), String> {
        let split = self.files.get(&id).ok_or("a file of the deck is missing")?;
        let lines: Vec<&str> = source::physical_lines(text).collect();
        let mut out: Vec<String> = Vec::new();
        let mut dirty = false;
        let mut depth = 0;
        // the line after the last one written
        let mut next = 0;
        let mut ended = false;
        for (i, c) in split.cards.iter().enumerate() {
            let at = c.line as usize - 1;
            out.extend(lines[next..at].iter().map(|l| l.to_string()));
            let word = (c.text.split_whitespace().next().unwrap_or("")).to_lowercase();
            let last = split.cards.get(i + 1);
            next = last.map_or(lines.len(), |n| n.line as usize - 1);
            let rest = lines[at + 1..next].iter();
            if word == ".end" {
                next = at;
                ended = true;
                break;
            }
            let definition = matches!(
                word.as_str(),
                ".subckt"
                    | ".ends"
                    | ".model"
                    | ".param"
                    | ".params"
                    | ".parameter"
                    | ".parameters"
                    | ".func"
                    | ".function"
                    | ".global"
                    | ".option"
                    | ".options"
                    | ".save"
                    | ".meas"
                    | ".measure"
                    | ".four"
                    | ".temp"
                    | ".inc"
                    | ".include"
                    | ".lib"
            );
            let new: Option<Vec<String>> = if let Some(t) = self.cards.get(&(id, c.line)) {
                dirty = true;
                Some(vec![wrap(t)])
            } else if inside == Some(true) && depth == 0 && !definition {
                Some(vec![])
            } else if matches!(word.as_str(), ".inc" | ".include" | ".lib" | ".loadbias") {
                self.include(id, &c.text, &word, dir, inside, &mut dirty)?
            } else {
                None
            };
            match word.as_str() {
                ".subckt" => depth += 1,
                ".ends" => depth -= 1,
                _ => {}
            }
            match new {
                None => out.extend(lines[at..next].iter().map(|l| l.to_string())),
                Some(new) => {
                    out.extend(new);
                    let mut encrypted = false;
                    for l in rest {
                        encrypted |= l.to_ascii_uppercase().contains("$CDNENCSTART");
                        // the old card's further lines
                        if encrypted || !l.trim_start().starts_with(['+', '(']) {
                            out.push(l.to_string());
                        }
                    }
                }
            }
        }
        if inside.is_none() {
            // before `.end` and the empty lines above it
            let blank = out.iter().rev().take_while(|l| l.trim().is_empty()).count();
            let at = out.len() - blank;
            // several cards in one text (a subcircuit) stay as they are
            let card = |t: &String| match t.contains('\n') {
                true => t.clone(),
                false => wrap(t),
            };
            out.splice(at..at, self.tail.iter().map(card));
        }
        if !ended || inside.is_none() {
            out.extend(lines[next..].iter().map(|l| l.to_string()));
        }
        Ok((out, dirty))
    }

    /// An `.inc` or `.lib` card of file `id`: the text of its file when something in there
    /// changed; `None`: the card stays.
    fn include(
        &self,
        id: u32,
        card: &str,
        word: &str,
        dir: &Path,
        inside: Option<bool>,
        dirty: &mut bool,
    ) -> Result<Option<Vec<String>>, String> {
        let rest = card[word.len()..].trim();
        let bare = |s: &str| s.trim_matches(['"', '\'']).to_string();
        let toks = split_tokens(rest);
        // as the loader reads it: a section needs the name in single quotes
        let section = (word == ".lib" && toks.len() > 1 && rest.starts_with('\''))
            .then(|| toks[1..].join(" "));
        let target = match &section {
            Some(_) => bare(&toks[0]),
            None => bare(rest),
        };
        let Some(path) = self.resolved(&target, id) else {
            return Ok(None);
        };
        let canon = library::canonical(&path);
        let same = |f: &library::FileInfo| f.path == canon;
        let Some(child) = self.lib.files.iter().position(same) else {
            return Ok(None);
        };
        let raw = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let (text, _) = source::decode(&raw);
        let mode = Some(inside == Some(true) || word == ".lib");
        let (lines, changed) = self.file(child as u32, &text, dir, mode)?;
        let name = from_dir(&path, dir);
        if !changed {
            // a card written into the deck looks for its file from there
            return Ok(inside.map(|_| match &section {
                Some(s) => vec![format!("{word} '{name}' {s}")],
                None => vec![format!("{word} \"{name}\"")],
            }));
        }
        let (own, main) = (&self.lib.files[child], &self.lib.files[0]);
        if section.is_some() || own.dialect != main.dialect {
            return Err(format!(
                "a changed value is in {name}, {}; put the value or the model into the deck",
                match section {
                    Some(_) => "in a section of it",
                    None => "which is written for another simulator than the deck",
                }
            ));
        }
        *dirty = true;
        let mut out = vec![format!("* from {name}:")];
        out.extend(lines);
        // what follows the last line end
        out.pop_if(|l| l.trim().is_empty());
        out.push(format!("* end of {name}"));
        Ok(Some(out))
    }
}

fn key(slot: &Slot) -> &str {
    match slot {
        Slot::Inst(_, k) | Slot::Copy(_, k) | Slot::Model(_, k) => k,
        Slot::Param(_) | Slot::Main(_) | Slot::Part(_) | Slot::Temp => "",
    }
}

/// Where the values of the assignments `name = value` in `text` begin.
fn assigned<'t>(text: &'t str, name: &'t str) -> impl Iterator<Item = usize> + 't {
    let b = text.as_bytes();
    let part = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'.';
    (1..text.len()).filter_map(move |i| {
        let end = i + name.len();
        let hit = !part(b[i - 1])
            && (text.get(i..end)).is_some_and(|t| t.eq_ignore_ascii_case(name))
            && b.get(end).is_some_and(|&c| !part(c));
        let after = text.get(end..).filter(|_| hit)?.trim_start();
        // `.param name value` (PSpice) has no `=`
        let v = after.strip_prefix('=').unwrap_or(after).trim_start();
        Some(text.len() - v.len())
    })
}

/// Length of the value of a model parameter at the start of `s`.
fn value_len(s: &str) -> usize {
    let mut depth = 0;
    for (i, c) in s.char_indices() {
        match c {
            '{' | '(' => depth += 1,
            ')' if depth == 0 => return i,
            '}' | ')' => depth -= 1,
            ',' | ' ' | '\t' if depth == 0 => return i,
            _ => {}
        }
    }
    s.len()
}

/// The main value on the card of the element `name`.
fn set_main(name: &str, toks: &mut Vec<String>, v: &str) -> Result<(), String> {
    for t in toks.iter_mut().skip(1) {
        if let Some((k, _)) = kv(t)
            && is_main_key(name, &k.to_lowercase())
        {
            *t = format!("{k}={v}");
            return Ok(());
        }
    }
    let at = match name.as_bytes().first() {
        Some(b'k') => toks.iter().rposition(|t| kv(t).is_none()).unwrap_or(0),
        Some(b'v' | b'i') => {
            let dc = toks.iter().position(|t| t.eq_ignore_ascii_case("dc"));
            let number = |t: &String| {
                kv(t).is_none() && t.starts_with(|c: char| c.is_ascii_digit() || "+-.{".contains(c))
            };
            match dc {
                Some(i) => i + 1,
                None if toks.get(3).is_some_and(number) => 3,
                None => {
                    let at = toks.len().min(3);
                    toks.insert(at, String::new());
                    at
                }
            }
        }
        _ => 3,
    };
    if at < 2 {
        return Err("its value is not found on its card".into());
    }
    let t = toks.get_mut(at).filter(|t| kv(t).is_none());
    *t.ok_or("its value is not found on its card")? = v.to_string();
    Ok(())
}

/// `key=v` on an element card; `model`: the place of the model name, which an area may follow.
fn set_key(toks: &mut Vec<String>, key: &str, v: &str, model: Option<usize>) {
    let new = format!("{key}={v}");
    let has = |t: &String| kv(t).is_some_and(|(k, _)| k.eq_ignore_ascii_case(key));
    if let Some(i) = toks.iter().skip(1).position(has) {
        toks[i + 1] = new;
        return;
    }
    if key == "area"
        && let Some(t) = model.and_then(|m| toks.get_mut(m + 1))
        && kv(t).is_none()
        && t.starts_with(|c: char| c.is_ascii_digit() || ".{".contains(c))
    {
        *t = v.to_string();
        return;
    }
    toks.push(new);
}

/// A long card on several lines, broken at blanks outside quotes and braces.
fn wrap(card: &str) -> String {
    let mut out = String::new();
    let (mut col, mut depth, mut quote) = (0, 0, false);
    for w in card.split_inclusive(' ') {
        if col > 0 && col + w.len() > 100 && depth == 0 && !quote {
            out.truncate(out.trim_end().len());
            out.push_str("\n+ ");
            col = 2;
        }
        for c in w.chars() {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                '"' => quote = !quote,
                _ => {}
            }
        }
        out.push_str(w);
        col += w.len();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_on_a_card() {
        let at = |t: &str, n: &str| {
            assigned(t, n)
                .map(|i| t[i..i + value_len(&t[i..])].to_string())
                .collect::<Vec<_>>()
        };
        let m = ".model D D(IS = 1e-14 N={a + b} vis=3 Is=2p)";
        assert_eq!(at(m, "is"), ["1e-14", "2p"]);
        assert_eq!(at(m, "n"), ["{a + b}"]);
        assert_eq!(at(".param a=1 ab = 2", "a"), ["1"]);
        assert_eq!(at(".PARAM rx 5k", "rx"), ["5k"]);
    }

    #[test]
    fn element_cards() {
        let main = |card: &str| {
            let mut t = split_tokens(card);
            let n = t[0].to_lowercase();
            set_main(&n, &mut t, "7").map(|()| t.join(" "))
        };
        for (old, new) in [
            ("R1 a b 1k tc=1m", "R1 a b 7 tc=1m"),
            ("C1 a b C=1n rser=1", "C1 a b C=7 rser=1"),
            ("K1 L1 L2 0.9", "K1 L1 L2 7"),
            ("V1 a 0 DC 5 AC 1", "V1 a 0 DC 7 AC 1"),
            ("V1 a 0 {x} AC 1", "V1 a 0 7 AC 1"),
            ("V1 a 0 AC 1", "V1 a 0 7 AC 1"),
            ("I1 a 0", "I1 a 0 7"),
        ] {
            assert_eq!(main(old).as_deref(), Ok(new));
        }
        assert!(main("R1 a b").is_err());
        let key = |card: &str, k: &str, m| {
            let mut t = split_tokens(card);
            set_key(&mut t, k, "7", m);
            t.join(" ")
        };
        assert_eq!(
            key("M1 d g s b n W=1u L=2u", "w", None),
            "M1 d g s b n w=7 L=2u"
        );
        assert_eq!(key("Q1 c b e n 2", "area", Some(4)), "Q1 c b e n 7");
        assert_eq!(key("Q1 c b e n", "area", Some(4)), "Q1 c b e n area=7");
    }

    #[test]
    fn long_cards_are_wrapped() {
        let card = format!(".model x D({})", "abc={1 + 2} ".repeat(30));
        let w = wrap(&card);
        assert!(w.lines().count() > 3 && w.lines().skip(1).all(|l| l.starts_with("+ ")));
        assert_eq!(w.replace("\n+ ", " "), card);
        assert!(
            w.lines()
                .all(|l| l.matches('{').count() == l.matches('}').count())
        );
    }
}

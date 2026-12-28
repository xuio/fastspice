//! Pass 1: the lines with keywords, the blocks they open, and the limits against broken or
//! hostile files. Pass 2 (`parse.rs`) reads one block when it is asked for.

use crate::keyword::{Class, class, normal, top_level};
use crate::{Error, Level, Note};
use std::collections::BTreeMap;

/// Limits of the reader. The format itself allows 1024 characters per line, 1000 rows per
/// waveform and 100 per I/V table; more is read with a notice up to these numbers.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub bytes: usize,
    pub line: usize,
    /// Models, and the same number each of submodels, selectors, components, package models.
    pub models: usize,
    pub pins: usize,
    pub package_pins: usize,
    pub waveform_rows: usize,
    pub iv_rows: usize,
    pub waveforms: usize,
}

/// None: every table is a list of what stands in the file, so the memory stays within a small multiple of
/// its size. For callers that read untrusted files.
impl Default for Limits {
    fn default() -> Limits {
        Limits {
            bytes: usize::MAX,
            line: usize::MAX,
            models: usize::MAX,
            pins: usize::MAX,
            package_pins: usize::MAX,
            waveform_rows: usize::MAX,
            iv_rows: usize::MAX,
            waveforms: usize::MAX,
        }
    }
}

/// The text at the top of the file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Header {
    pub version: String,
    pub file_name: String,
    pub file_rev: String,
    pub date: String,
    pub source: String,
    pub notes: String,
    pub disclaimer: String,
    pub copyright: String,
}

/// A block of the file: its name as written and the line of its keyword.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    pub name: String,
    pub line: usize,
    /// Byte range from the keyword line to the next block.
    pub(crate) from: usize,
    pub(crate) to: usize,
    /// The comment character in force at the start.
    pub(crate) comment: u8,
}

/// How often a keyword occurs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeywordCount {
    /// In normal form: lower case, blanks for underscores.
    pub keyword: String,
    pub class: Class,
    pub count: usize,
    pub first_line: usize,
}

/// An IBIS file (`.ibs` or `.pkg`) with its index.
#[derive(Clone, Debug)]
pub struct Ibis {
    pub(crate) data: Vec<u8>,
    pub(crate) limits: Limits,
    sep: u8,
    pub header: Header,
    pub components: Vec<Named>,
    pub models: Vec<Named>,
    pub submodels: Vec<Named>,
    pub selectors: Vec<Named>,
    pub packages: Vec<Named>,
    pub keywords: Vec<KeywordCount>,
    /// What pass 1 found.
    pub notes: Vec<Note>,
    maps: [BTreeMap<String, Vec<usize>>; 5],
}

/// The blocks of a file that have names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Component,
    Model,
    Submodel,
    Selector,
    Package,
}

impl Kind {
    pub(crate) fn name(self) -> &'static str {
        [
            "component",
            "model",
            "submodel",
            "model selector",
            "package model",
        ][self as usize]
    }
}

/// Bytes as text: the format is ASCII; other bytes are read as Latin-1.
pub(crate) fn text(b: &[u8]) -> String {
    b.iter().map(|&c| c as char).collect()
}

/// One line of the file without its comment.
pub(crate) struct Line<'a> {
    pub no: usize,
    pub from: usize,
    pub text: &'a [u8],
}

pub(crate) enum Item<'a> {
    /// Keyword in normal form and the rest of the line.
    Keyword(String, &'a [u8]),
    Data(&'a [u8]),
}

pub(crate) struct Lines<'a> {
    data: &'a [u8],
    at: usize,
    end: usize,
    no: usize,
    sep: u8,
    pub comment: u8,
}

impl<'a> Lines<'a> {
    /// The next line that is not empty.
    pub fn next(&mut self) -> Option<(Line<'a>, Item<'a>)> {
        while self.at < self.end {
            let from = self.at;
            let rest = &self.data[from..self.end];
            let len = rest
                .iter()
                .position(|&c| c == self.sep)
                .unwrap_or(rest.len());
            self.at = from + len + 1;
            self.no += 1;
            let whole = rest[..len].trim_ascii();
            let l = match whole.iter().position(|&c| c == self.comment) {
                Some(i) => whole[..i].trim_ascii_end(),
                None => whole,
            };
            // the argument of [Comment Char] may contain the old and the new character
            let l = if starts_comment_char(whole) { whole } else { l };
            if l.is_empty() {
                continue;
            }
            let line = Line {
                no: self.no,
                from,
                text: l,
            };
            if l[0] == b'['
                && let Some(i) = l.iter().position(|&c| c == b']')
            {
                let (k, a) = (normal(&l[1..i]), l[i + 1..].trim_ascii());
                if k == "comment char" {
                    // "|_char": the character, then the word
                    if let Some(&c) = a.first() {
                        self.comment = c;
                    }
                }
                return Some((line, Item::Keyword(k, a)));
            }
            return Some((line, Item::Data(l)));
        }
        None
    }
}

fn starts_comment_char(l: &[u8]) -> bool {
    l.len() > 13 && l[0] == b'[' && normal(&l[1..13]) == "comment char" && l[13] == b']'
}

impl Ibis {
    /// Reads a file with the default limits.
    pub fn read(data: Vec<u8>) -> Result<Ibis, Error> {
        Ibis::read_with(data, Limits::default())
    }

    pub fn read_with(data: Vec<u8>, limits: Limits) -> Result<Ibis, Error> {
        if data.len() > limits.bytes {
            return Err(Error::new(format!(
                "file of {} bytes (limit {})",
                data.len(),
                limits.bytes
            )));
        }
        if data.contains(&0) {
            return Err(Error::new("not an IBIS file: it contains zero bytes"));
        }
        let sep = if data.contains(&b'\n') { b'\n' } else { b'\r' };
        let mut f = Ibis {
            data: Vec::new(),
            limits,
            sep,
            header: Header::default(),
            components: vec![],
            models: vec![],
            submodels: vec![],
            selectors: vec![],
            packages: vec![],
            keywords: vec![],
            notes: vec![],
            maps: Default::default(),
        };
        f.index(&data)?;
        f.data = data;
        Ok(f)
    }

    fn index(&mut self, data: &[u8]) -> Result<(), Error> {
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        let mut open: Option<(Kind, usize)> = None;
        let mut head = true;
        let mut column_1 = true;
        let mut field = String::new();
        let (mut end, mut long, mut high) = (0usize, 0usize, 0usize);
        let mut it = Lines {
            data,
            at: 0,
            end: data.len(),
            no: 0,
            sep: self.sep,
            comment: b'|',
        };
        while let Some((l, item)) = it.next() {
            if l.text.len() > self.limits.line {
                return Err(Error::at(
                    l.no,
                    format!(
                        "line of {} characters (limit {})",
                        l.text.len(),
                        self.limits.line
                    ),
                ));
            }
            if l.text.len() > 1024 && long == 0 {
                long = l.no;
            }
            if high == 0 && !l.text.is_ascii() {
                high = l.no;
            }
            let (k, arg) = match item {
                Item::Data(t) => {
                    if self.keywords.is_empty() {
                        return Err(Error::at(
                            l.no,
                            "not an IBIS file: the first keyword must be [IBIS Ver]",
                        ));
                    }
                    if head {
                        self.header_text(&field, t);
                    }
                    if end > 0 {
                        self.note(
                            Level::Warning,
                            "after-end",
                            l.no,
                            "text after [End] is ignored",
                        );
                        break;
                    }
                    continue;
                }
                Item::Keyword(k, a) => {
                    // keywords begin in column 1 ("SYNTAX RULES"). Indented ones are read too,
                    // but not in the free text at the top, which may talk about keywords
                    let indented = data[l.from].is_ascii_whitespace();
                    if self.keywords.is_empty() {
                        column_1 = !indented;
                    }
                    let prose = matches!(
                        field.as_str(),
                        "source" | "notes" | "disclaimer" | "copyright"
                    );
                    if column_1 && indented && head && prose {
                        self.header_text(&field, l.text);
                        continue;
                    }
                    (k, a)
                }
            };
            if self.keywords.is_empty() && k != "ibis ver" {
                return Err(Error::at(
                    l.no,
                    format!("not an IBIS file: the first keyword is [{k}], not [IBIS Ver]"),
                ));
            }
            if end > 0 {
                self.note(
                    Level::Warning,
                    "after-end",
                    l.no,
                    "text after [End] is ignored",
                );
                break;
            }
            match seen.get(&k) {
                Some(&i) => self.keywords[i].count += 1,
                None => {
                    if self.keywords.len() >= 1000 {
                        return Err(Error::at(l.no, "more than 1000 different keywords"));
                    }
                    seen.insert(k.clone(), self.keywords.len());
                    self.keywords.push(KeywordCount {
                        class: class(&k),
                        keyword: k.clone(),
                        count: 1,
                        first_line: l.no,
                    });
                }
            }
            if top_level(&k) {
                if let Some((kind, i)) = open.take() {
                    self.list_mut(kind)[i].to = l.from;
                }
                head = false;
                let kind = match k.as_str() {
                    "component" => Some(Kind::Component),
                    "model" => Some(Kind::Model),
                    "submodel" => Some(Kind::Submodel),
                    "model selector" => Some(Kind::Selector),
                    "define package model" => Some(Kind::Package),
                    "end" => {
                        end = l.no;
                        None
                    }
                    _ => None,
                };
                if let Some(kind) = kind {
                    let whole = matches!(kind, Kind::Component | Kind::Package);
                    let name = if whole {
                        arg
                    } else {
                        let n = arg.iter().position(u8::is_ascii_whitespace);
                        &arg[..n.unwrap_or(arg.len())]
                    };
                    let name = text(name);
                    if name.is_empty() {
                        self.note(
                            Level::Error,
                            "no-name",
                            l.no,
                            format!("[{k}] without a name"),
                        );
                        continue;
                    }
                    let n = self.list_mut(kind).len();
                    if n >= self.limits.models {
                        return Err(Error::at(
                            l.no,
                            format!("more than {} blocks [{k}]", self.limits.models),
                        ));
                    }
                    let at = self.maps[kind as usize].entry(name.clone()).or_default();
                    at.push(n);
                    let twice = at.len() == 2;
                    let first = at[0];
                    if twice {
                        let m = format!(
                            "[{k}] {name} is defined twice (first in line {}): it cannot be used \
                             by name",
                            self.list_mut(kind)[first].line
                        );
                        self.note(Level::Error, "duplicate", l.no, m);
                    }
                    self.list_mut(kind).push(Named {
                        name,
                        line: l.no,
                        from: l.from,
                        to: data.len(),
                        comment: it.comment,
                    });
                    open = Some((kind, n));
                }
            } else if head {
                field = k;
                self.header_text(&field.clone(), arg);
            }
        }
        if self.keywords.is_empty() {
            return Err(Error::new("not an IBIS file: no keyword found"));
        }
        if end == 0 {
            self.note(
                Level::Warning,
                "no-end",
                it.no,
                "[End] is missing: is the file complete?",
            );
        }
        if long > 0 {
            self.note(
                Level::Notice,
                "long-line",
                long,
                "line longer than 1024 characters",
            );
        }
        if high > 0 {
            self.note(
                Level::Notice,
                "not-ascii",
                high,
                "characters outside ASCII, read as Latin-1",
            );
        }
        Ok(())
    }

    fn header_text(&mut self, k: &str, t: &[u8]) {
        let h = &mut self.header;
        let f = match k {
            "ibis ver" => &mut h.version,
            "file name" => &mut h.file_name,
            "file rev" => &mut h.file_rev,
            "date" => &mut h.date,
            "source" => &mut h.source,
            "notes" => &mut h.notes,
            "disclaimer" => &mut h.disclaimer,
            "copyright" => &mut h.copyright,
            _ => return,
        };
        // a long licence text is kept, a megabyte of it is not
        if !t.is_empty() && f.len() < 65_536 {
            if !f.is_empty() {
                f.push('\n');
            }
            f.push_str(&text(t));
        }
    }

    fn note(&mut self, level: Level, code: &'static str, line: usize, msg: impl Into<String>) {
        if self.notes.len() < 1000 {
            self.notes.push(Note {
                level,
                code,
                line,
                subject: String::new(),
                msg: msg.into(),
            });
        }
    }

    fn list_mut(&mut self, k: Kind) -> &mut Vec<Named> {
        match k {
            Kind::Component => &mut self.components,
            Kind::Model => &mut self.models,
            Kind::Submodel => &mut self.submodels,
            Kind::Selector => &mut self.selectors,
            Kind::Package => &mut self.packages,
        }
    }

    pub(crate) fn list(&self, k: Kind) -> &[Named] {
        match k {
            Kind::Component => &self.components,
            Kind::Model => &self.models,
            Kind::Submodel => &self.submodels,
            Kind::Selector => &self.selectors,
            Kind::Package => &self.packages,
        }
    }

    pub(crate) fn has(&self, k: Kind, name: &str) -> bool {
        self.maps[k as usize].contains_key(name)
    }

    /// A component names a `[Package Model]` that this file does not define.
    pub fn package_elsewhere(&self) -> bool {
        let of = |n: &Named| self.component(&n.name).ok()?.package_model;
        let mut names = self.components.iter().filter_map(of);
        names.any(|(name, _)| !self.has(Kind::Package, &name))
    }

    /// The block with exactly this name; otherwise an error that names similar ones.
    pub(crate) fn find(&self, k: Kind, name: &str) -> Result<&Named, Error> {
        let list = self.list(k);
        match self.maps[k as usize].get(name).map(Vec::as_slice) {
            Some([i]) => Ok(&list[*i]),
            Some(v) => Err(Error::at(
                list[v[1]].line,
                format!("{} '{name}' is defined {} times", k.name(), v.len()),
            )),
            None => {
                let near = similar(name, list.iter().map(|n| n.name.as_str()));
                Err(Error::new(format!(
                    "no {} '{name}'{}",
                    k.name(),
                    match near.as_slice() {
                        [] => String::new(),
                        v => format!("; similar: {}", v.join(", ")),
                    }
                )))
            }
        }
    }

    pub(crate) fn lines(&self, b: &Named) -> Lines<'_> {
        Lines {
            data: &self.data,
            at: b.from,
            end: b.to,
            no: b.line - 1,
            sep: self.sep,
            comment: b.comment,
        }
    }
}

/// Up to three names close to `name`: equal but for upper and lower case first, then by edit
/// distance (at most a third of the length), ties in file order.
pub(crate) fn similar<'a>(name: &str, all: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let a: Vec<u8> = name.to_ascii_lowercase().into_bytes();
    if a.len() > 64 {
        return vec![];
    }
    let mut v: Vec<(usize, &str)> = all
        .filter(|s| s.len().abs_diff(name.len()) <= 2 + a.len() / 3 && s.len() <= 100)
        .map(|s| (distance(&a, &s.to_ascii_lowercase().into_bytes()), s))
        .filter(|(d, _)| *d <= 1 + a.len() / 3)
        .collect();
    v.sort_by_key(|(d, _)| *d);
    v.dedup_by_key(|(_, s)| *s);
    v.into_iter().take(3).map(|(_, s)| s).collect()
}

fn distance(a: &[u8], b: &[u8]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut diag = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let best = (diag + usize::from(x != y))
                .min(row[j] + 1)
                .min(row[j + 1] + 1);
            diag = row[j + 1];
            row[j + 1] = best;
        }
    }
    row[b.len()]
}

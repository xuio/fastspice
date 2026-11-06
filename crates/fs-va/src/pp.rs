//! Verilog-A preprocessor (VAMS LRM 2.4 chapter 10, compact-model subset).
//!
//! Supported: comments, `` `define`` (object-like and with arguments, `\` line
//! continuation), `` `undef``, `` `ifdef``/`` `ifndef``/`` `elsif``/`` `else``/`` `endif``,
//! `` `include "file"``, macro use with nested expansion; ignored (no effect on analog
//! semantics): `` `timescale``, `` `resetall``, `` `default_nettype``, `` `celldefine``,
//! `` `endcelldefine``, `` `begin_keywords``, `` `end_keywords``, `` `default_transition``.
//! Anything else after a backtick that is not a defined macro declines with
//! `va:pp:<name>`.
//!
//! `disciplines.vams` and `constants.vams` always resolve to fastspice's own headers
//! (written from the LRM tables, see `vams/`), also when a model ships its own copy, so
//! every model sees the same natures and constants. The legacy names `discipline.h`,
//! `disciplines.h` and `constants.h` are aliases of the same two headers.
//!
//! The output is one text with comments replaced by spaces and a line map from output
//! offsets to source locations; macro expansions are attributed to the line of the macro use.

use crate::{Decline, Loc, SourceMap, VaResult};
use std::collections::HashMap;

pub const DISCIPLINES_VAMS: &str = include_str!("../vams/disciplines.vams");
pub const CONSTANTS_VAMS: &str = include_str!("../vams/constants.vams");

/// Guard: nested `include depth (a cycle would recurse forever).
pub const MAX_INCLUDE_DEPTH: usize = 32;
/// Guard: nested macro expansion depth (a self-referential macro would recurse forever).
pub const MAX_EXPAND_DEPTH: usize = 64;
/// Guard: total expanded output size (macro blow-up), bytes.
pub const MAX_OUTPUT: usize = 64 << 20;

#[derive(Clone, Debug)]
pub struct Options {
    /// Macros predefined before the first line (name, body).
    pub predefined: Vec<(String, String)>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            predefined: vec![
                ("__FASTSPICE__".into(), "1".into()),
                ("__VAMS_COMPACT_MODELING__".into(), "1".into()),
            ],
        }
    }
}

#[derive(Clone, Debug)]
struct Macro {
    params: Option<Vec<String>>,
    body: String,
}

/// Preprocessed text plus the map from output byte offsets to source locations.
#[derive(Clone, Debug, Default)]
pub struct PpOutput {
    pub text: String,
    /// `(offset, loc)` sorted by offset: bytes from `offset` on come from `loc`.
    pub map: Vec<(usize, Loc)>,
}

impl PpOutput {
    pub fn loc_at(&self, off: usize) -> Loc {
        match self.map.binary_search_by(|e| e.0.cmp(&off)) {
            Ok(i) => self.map[i].1,
            Err(0) => self.map.first().map(|e| e.1).unwrap_or_default(),
            Err(i) => self.map[i - 1].1,
        }
    }
    fn push_loc(&mut self, loc: Loc) {
        if self.map.last().map(|e| e.1) != Some(loc) {
            let off = self.text.len();
            if let Some(last) = self.map.last_mut()
                && last.0 == off
            {
                last.1 = loc;
                return;
            }
            self.map.push((off, loc));
        }
    }
}

#[derive(Clone, Copy)]
struct Cond {
    /// The enclosing region is active.
    parent: bool,
    /// Some branch of this conditional was taken.
    taken: bool,
    /// The current branch is active.
    active: bool,
    in_else: bool,
}

struct Pp<'a> {
    read: &'a mut dyn FnMut(&str) -> Option<String>,
    sm: &'a mut SourceMap,
    macros: HashMap<String, Macro>,
    out: PpOutput,
    conds: Vec<Cond>,
    depth: usize,
}

pub fn preprocess(
    path: &str,
    read: &mut dyn FnMut(&str) -> Option<String>,
    sm: &mut SourceMap,
    opts: &Options,
) -> VaResult<PpOutput> {
    let text = read(path).ok_or_else(|| {
        Decline::new(
            "va:io:not_found",
            Loc::default(),
            format!("cannot read {path}"),
        )
    })?;
    let mut pp = Pp {
        read,
        sm,
        macros: HashMap::new(),
        out: PpOutput::default(),
        conds: Vec::new(),
        depth: 0,
    };
    for (n, b) in &opts.predefined {
        pp.macros.insert(
            n.clone(),
            Macro {
                params: None,
                body: b.clone(),
            },
        );
    }
    let fid = pp.sm.add(path);
    pp.file(fid, path, &text)?;
    if !pp.conds.is_empty() {
        return Err(Decline::new(
            "va:pp:unterminated_ifdef",
            Loc { file: fid, line: 1 },
            "`ifdef without `endif",
        ));
    }
    Ok(pp.out)
}

/// Replace `//` and `/* */` comments by spaces (newlines kept), respecting strings.
pub fn strip_comments(s: &str) -> String {
    let b = s.as_bytes();
    let mut o = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'"' {
            o.push(c);
            i += 1;
            while i < b.len() && b[i] != b'"' && b[i] != b'\n' {
                if b[i] == b'\\' && i + 1 < b.len() {
                    o.push(b[i]);
                    i += 1;
                }
                o.push(b[i]);
                i += 1;
            }
            if i < b.len() && b[i] == b'"' {
                o.push(b'"');
                i += 1;
            }
        } else if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                o.push(b' ');
                i += 1;
            }
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            o.extend_from_slice(b"  ");
            i += 2;
            while i < b.len() && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                o.push(if b[i] == b'\n' { b'\n' } else { b' ' });
                i += 1;
            }
            if i < b.len() {
                o.extend_from_slice(b"  ");
                i += 2;
            }
        } else {
            o.push(c);
            i += 1;
        }
    }
    // Only ASCII bytes were replaced by ASCII bytes, so UTF-8 stays valid.
    String::from_utf8(o).unwrap_or_default()
}

fn is_id_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_'
}
fn is_id(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'$'
}

fn dir_of(p: &str) -> &str {
    match p.rfind('/') {
        Some(i) => &p[..i],
        None => "",
    }
}

impl Pp<'_> {
    fn active(&self) -> bool {
        self.conds.last().map(|c| c.active).unwrap_or(true)
    }

    fn file(&mut self, fid: u32, path: &str, raw: &str) -> VaResult<()> {
        let text = strip_comments(raw);
        let b = text.as_bytes();
        let mut line: u32 = 1;
        let mut i = 0;
        let cond_base = self.conds.len();
        self.out.push_loc(Loc { file: fid, line });
        while i < b.len() {
            let c = b[i];
            let loc = Loc { file: fid, line };
            if c == b'\n' {
                self.out.text.push('\n');
                line += 1;
                self.out.push_loc(Loc { file: fid, line });
                i += 1;
                continue;
            }
            if c == b'"' {
                // string literal: copy verbatim (no macro expansion inside)
                let st = i;
                i += 1;
                while i < b.len() && b[i] != b'"' && b[i] != b'\n' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i = (i + 1).min(b.len());
                if self.active() {
                    self.out.text.push_str(&text[st..i]);
                }
                continue;
            }
            if c == b'`' && i + 1 < b.len() && is_id_start(b[i + 1]) {
                let st = i + 1;
                let mut e = st;
                while e < b.len() && is_id(b[e]) {
                    e += 1;
                }
                let name = &text[st..e];
                i = e;
                match name {
                    "ifdef" | "ifndef" | "elsif" => {
                        let (m, ni) = ident_after(&text, i).ok_or_else(|| {
                            Decline::new("va:pp:syntax", loc, format!("`{name} without a name"))
                        })?;
                        i = ni;
                        let def = self.macros.contains_key(m);
                        if name == "elsif" {
                            let top = self.conds.len();
                            if top <= cond_base {
                                return Err(Decline::new(
                                    "va:pp:syntax",
                                    loc,
                                    "`elsif without `ifdef",
                                ));
                            }
                            let c = &mut self.conds[top - 1];
                            if c.in_else {
                                return Err(Decline::new(
                                    "va:pp:syntax",
                                    loc,
                                    "`elsif after `else",
                                ));
                            }
                            c.active = c.parent && !c.taken && def;
                            c.taken |= c.active;
                        } else {
                            let parent = self.active();
                            let want = if name == "ifdef" { def } else { !def };
                            self.conds.push(Cond {
                                parent,
                                taken: parent && want,
                                active: parent && want,
                                in_else: false,
                            });
                        }
                    }
                    "else" => {
                        let top = self.conds.len();
                        if top <= cond_base {
                            return Err(Decline::new("va:pp:syntax", loc, "`else without `ifdef"));
                        }
                        let c = &mut self.conds[top - 1];
                        if c.in_else {
                            return Err(Decline::new("va:pp:syntax", loc, "second `else"));
                        }
                        c.in_else = true;
                        c.active = c.parent && !c.taken;
                        c.taken = true;
                    }
                    "endif" => {
                        if self.conds.len() <= cond_base {
                            return Err(Decline::new("va:pp:syntax", loc, "`endif without `ifdef"));
                        }
                        self.conds.pop();
                    }
                    _ if !self.active() => {}
                    "define" => {
                        let (n, nl) = self.define(&text, &mut i, loc)?;
                        for _ in 0..nl {
                            self.out.text.push('\n');
                            line += 1;
                            self.out.push_loc(Loc { file: fid, line });
                        }
                        let _ = n;
                    }
                    "undef" => {
                        let (m, ni) = ident_after(&text, i).ok_or_else(|| {
                            Decline::new("va:pp:syntax", loc, "`undef without a name")
                        })?;
                        self.macros.remove(m);
                        i = ni;
                    }
                    "include" => {
                        let mut j = i;
                        while j < b.len() && (b[j] == b' ' || b[j] == b'\t') {
                            j += 1;
                        }
                        if j >= b.len() || b[j] != b'"' {
                            return Err(Decline::new(
                                "va:pp:include_syntax",
                                loc,
                                "`include expects a \"file\"",
                            ));
                        }
                        let s = j + 1;
                        let mut e = s;
                        while e < b.len() && b[e] != b'"' && b[e] != b'\n' {
                            e += 1;
                        }
                        let name = text[s..e].to_string();
                        i = (e + 1).min(b.len());
                        self.include(path, &name, loc)?;
                        self.out.push_loc(Loc { file: fid, line });
                    }
                    "timescale" | "default_nettype" | "default_transition" | "begin_keywords" => {
                        // rest of the line carries the argument; no analog effect
                        while i < b.len() && b[i] != b'\n' {
                            i += 1;
                        }
                    }
                    "resetall" | "celldefine" | "endcelldefine" | "end_keywords" => {}
                    _ => {
                        let (exp, ni, nl) = self.use_macro(&text, name, i, loc, 0)?;
                        i = ni;
                        self.out.text.push_str(&exp);
                        for _ in 0..nl {
                            self.out.text.push('\n');
                            line += 1;
                            self.out.push_loc(Loc { file: fid, line });
                        }
                        if self.out.text.len() > MAX_OUTPUT {
                            return Err(Decline::new(
                                "va:pp:too_large",
                                loc,
                                "macro expansion exceeds the output guard",
                            ));
                        }
                    }
                }
                continue;
            }
            if self.active() {
                if is_id_start(c) {
                    // copy whole identifiers so a backtick never splits one
                    let st = i;
                    while i < b.len() && is_id(b[i]) {
                        i += 1;
                    }
                    self.out.text.push_str(&text[st..i]);
                    continue;
                }
                let ch = text[i..].chars().next().unwrap_or(' ');
                self.out.text.push(ch);
                i += ch.len_utf8();
            } else {
                i += 1;
            }
        }
        if self.conds.len() != cond_base {
            return Err(Decline::new(
                "va:pp:unterminated_ifdef",
                Loc { file: fid, line },
                "`ifdef not closed in this file",
            ));
        }
        Ok(())
    }

    fn include(&mut self, includer: &str, name: &str, loc: Loc) -> VaResult<()> {
        if self.depth >= MAX_INCLUDE_DEPTH {
            return Err(Decline::new(
                "va:pp:include_depth",
                loc,
                format!("include depth over {MAX_INCLUDE_DEPTH} at {name}"),
            ));
        }
        let base = name.rsplit('/').next().unwrap_or(name);
        let (shown, text) = match base {
            "disciplines.vams" | "discipline.h" | "disciplines.h" => {
                (format!("<builtin>/{base}"), DISCIPLINES_VAMS.to_string())
            }
            "constants.vams" | "constants.h" => {
                (format!("<builtin>/{base}"), CONSTANTS_VAMS.to_string())
            }
            _ => {
                let d = dir_of(includer);
                let joined = if d.is_empty() || name.starts_with('/') {
                    name.to_string()
                } else {
                    format!("{d}/{name}")
                };
                match (self.read)(&joined) {
                    Some(t) => (joined, t),
                    None => match (self.read)(name) {
                        Some(t) => (name.to_string(), t),
                        None => {
                            return Err(Decline::new(
                                "va:pp:include_not_found",
                                loc,
                                format!("cannot read `include \"{name}\""),
                            ));
                        }
                    },
                }
            }
        };
        let fid = self.sm.add(&shown);
        self.depth += 1;
        let r = self.file(fid, &shown, &text);
        self.depth -= 1;
        r
    }

    /// Parse a `define at `i` (just after the keyword). Returns the macro name and the
    /// number of newlines consumed by `\` continuations.
    fn define(&mut self, text: &str, i: &mut usize, loc: Loc) -> VaResult<(String, usize)> {
        let b = text.as_bytes();
        let (name, mut j) = ident_after(text, *i)
            .ok_or_else(|| Decline::new("va:pp:syntax", loc, "`define without a name"))?;
        let name = name.to_string();
        let mut params = None;
        if j < b.len() && b[j] == b'(' {
            // function-like only when '(' follows the name directly
            let mut ps = Vec::new();
            j += 1;
            loop {
                while j < b.len() && (b[j] == b' ' || b[j] == b'\t') {
                    j += 1;
                }
                if j < b.len() && b[j] == b')' {
                    j += 1;
                    break;
                }
                let (p, nj) = ident_after(text, j).ok_or_else(|| {
                    Decline::new(
                        "va:pp:syntax",
                        loc,
                        format!("bad parameter list of `{name}"),
                    )
                })?;
                ps.push(p.to_string());
                j = nj;
                while j < b.len() && (b[j] == b' ' || b[j] == b'\t') {
                    j += 1;
                }
                match b.get(j) {
                    Some(b',') => j += 1,
                    Some(b')') => {
                        j += 1;
                        break;
                    }
                    _ => {
                        return Err(Decline::new(
                            "va:pp:syntax",
                            loc,
                            format!("bad parameter list of `{name}"),
                        ));
                    }
                }
            }
            params = Some(ps);
        }
        let mut body = String::new();
        let mut nl = 0;
        while j < b.len() && b[j] != b'\n' {
            if b[j] == b'\\' {
                // continuation: backslash followed by optional spaces and a newline
                let mut k = j + 1;
                while k < b.len() && (b[k] == b' ' || b[k] == b'\t' || b[k] == b'\r') {
                    k += 1;
                }
                if k < b.len() && b[k] == b'\n' {
                    body.push(' ');
                    nl += 1;
                    j = k + 1;
                    continue;
                }
            }
            let ch = text[j..].chars().next().unwrap_or(' ');
            body.push(ch);
            j += ch.len_utf8();
        }
        *i = j;
        self.macros.insert(
            name.clone(),
            Macro {
                params,
                body: body.trim().to_string(),
            },
        );
        Ok((name, nl))
    }

    /// Expand macro `name` used at `i` (just after the name) in `text`. Returns the
    /// expansion, the index after the use (including arguments) and the newlines consumed.
    fn use_macro(
        &self,
        text: &str,
        name: &str,
        i: usize,
        loc: Loc,
        depth: usize,
    ) -> VaResult<(String, usize, usize)> {
        if depth > MAX_EXPAND_DEPTH {
            return Err(Decline::new(
                "va:pp:macro_depth",
                loc,
                format!("macro expansion deeper than {MAX_EXPAND_DEPTH} at `{name}"),
            ));
        }
        let m = match self.macros.get(name) {
            Some(m) => m,
            None => {
                return Err(Decline::new(
                    format!("va:pp:{}", key_part(name)),
                    loc,
                    format!("undefined macro or unsupported directive `{name}"),
                ));
            }
        };
        let b = text.as_bytes();
        let mut j = i;
        let mut nl = 0;
        let body = match &m.params {
            None => m.body.clone(),
            Some(ps) => {
                let mut k = j;
                while k < b.len() && b[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k >= b.len() || b[k] != b'(' {
                    return Err(Decline::new(
                        "va:pp:macro_args",
                        loc,
                        format!("macro `{name} needs arguments"),
                    ));
                }
                nl += text[j..k].matches('\n').count();
                let (args, e, n2) = split_args(text, k + 1).ok_or_else(|| {
                    Decline::new(
                        "va:pp:macro_args",
                        loc,
                        format!("unterminated arguments of `{name}"),
                    )
                })?;
                nl += n2;
                j = e;
                if args.len() != ps.len() && !(ps.is_empty() && args.len() == 1) {
                    return Err(Decline::new(
                        "va:pp:macro_args",
                        loc,
                        format!(
                            "macro `{name} takes {} arguments, got {}",
                            ps.len(),
                            args.len()
                        ),
                    ));
                }
                substitute(&m.body, ps, &args)
            }
        };
        let exp = self.rescan(&body, loc, depth + 1)?;
        Ok((exp, j, nl))
    }

    /// Expand macro uses inside an expansion (no directives allowed there).
    fn rescan(&self, s: &str, loc: Loc, depth: usize) -> VaResult<String> {
        if !s.contains('`') {
            return Ok(s.to_string());
        }
        let b = s.as_bytes();
        let mut o = String::with_capacity(s.len());
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'"' {
                let st = i;
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i = (i + 1).min(b.len());
                o.push_str(&s[st..i]);
                continue;
            }
            if b[i] == b'`' && i + 1 < b.len() && is_id_start(b[i + 1]) {
                let st = i + 1;
                let mut e = st;
                while e < b.len() && is_id(b[e]) {
                    e += 1;
                }
                let name = &s[st..e];
                if matches!(
                    name,
                    "define"
                        | "undef"
                        | "ifdef"
                        | "ifndef"
                        | "else"
                        | "elsif"
                        | "endif"
                        | "include"
                ) {
                    return Err(Decline::new(
                        "va:pp:directive_in_macro",
                        loc,
                        format!("`{name} inside a macro body"),
                    ));
                }
                let (exp, ni, _) = self.use_macro(s, name, e, loc, depth)?;
                o.push_str(&exp);
                i = ni;
                continue;
            }
            let ch = s[i..].chars().next().unwrap_or(' ');
            o.push(ch);
            i += ch.len_utf8();
        }
        Ok(o)
    }
}

fn key_part(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Skip blanks (not newlines) and read an identifier.
fn ident_after(text: &str, i: usize) -> Option<(&str, usize)> {
    let b = text.as_bytes();
    let mut j = i;
    while j < b.len() && (b[j] == b' ' || b[j] == b'\t') {
        j += 1;
    }
    if j >= b.len() || !is_id_start(b[j]) {
        return None;
    }
    let s = j;
    while j < b.len() && is_id(b[j]) {
        j += 1;
    }
    Some((&text[s..j], j))
}

/// Split macro arguments starting after '(' at depth 0 commas. Returns the trimmed
/// arguments, the index after ')' and the newlines inside.
fn split_args(text: &str, start: usize) -> Option<(Vec<String>, usize, usize)> {
    let b = text.as_bytes();
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    let mut nl = 0;
    let mut i = start;
    while i < b.len() {
        let c = b[i];
        match c {
            b'"' => {
                let st = i;
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i = (i + 1).min(b.len());
                cur.push_str(&text[st..i]);
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' if depth > 0 => depth -= 1,
            b')' => {
                args.push(cur.trim().to_string());
                return Some((args, i + 1, nl));
            }
            b',' if depth == 0 => {
                args.push(cur.trim().to_string());
                cur.clear();
                i += 1;
                continue;
            }
            b'\n' => {
                nl += 1;
                cur.push(' ');
                i += 1;
                continue;
            }
            _ => {}
        }
        let ch = text[i..].chars().next().unwrap_or(' ');
        cur.push(ch);
        i += ch.len_utf8();
    }
    None
}

/// Replace whole-identifier occurrences of the formals by the actuals (outside strings).
fn substitute(body: &str, formals: &[String], actuals: &[String]) -> String {
    let b = body.as_bytes();
    let mut o = String::with_capacity(body.len());
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'"' {
            let st = i;
            i += 1;
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i = (i + 1).min(b.len());
            o.push_str(&body[st..i]);
            continue;
        }
        if is_id_start(c) || c == b'`' || c == b'$' {
            let st = i;
            i += 1;
            while i < b.len() && is_id(b[i]) {
                i += 1;
            }
            let w = &body[st..i];
            match formals.iter().position(|f| f == w) {
                // purely textual (LRM 10.2): no parentheses are added around actuals
                Some(k) => o.push_str(actuals.get(k).map(String::as_str).unwrap_or("")),
                None => o.push_str(w),
            }
            continue;
        }
        let ch = body[i..].chars().next().unwrap_or(' ');
        o.push(ch);
        i += ch.len_utf8();
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(files: &[(&str, &str)]) -> VaResult<String> {
        let map: HashMap<String, String> = files
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        let mut rd = |n: &str| map.get(n).cloned();
        let mut sm = SourceMap::default();
        preprocess(files[0].0, &mut rd, &mut sm, &Options::default()).map(|o| o.text)
    }

    #[test]
    fn comments_and_defines() {
        let t = run(&[(
            "a.va",
            "`define A 3 // c\nx = `A; /* y\n z */ w\n`define F(a,b) ((a)+b)\ny=`F(1, g(2,3));",
        )])
        .unwrap();
        assert!(t.contains("x = 3;"), "{t}");
        assert!(t.contains("y=((1)+g(2,3));"), "{t}");
        assert_eq!(t.matches('\n').count(), 4);
    }

    #[test]
    fn substitution_is_not_textual_inside_words() {
        // a formal `a` must not replace the `a` inside `abs`; actuals are not parenthesized
        let t = run(&[("a.va", "`define F(a) abs(a)*a\nq=`F(x+1);")]).unwrap();
        assert!(t.contains("q=abs(x+1)*x+1;"), "{t}");
    }

    #[test]
    fn conditionals() {
        let src = "`define X\n`ifdef X\na\n`ifndef X\nb\n`else\nc\n`endif\n`elsif Y\nd\n`else\ne\n`endif\n`ifdef Q f `else g `endif";
        let t = run(&[("a.va", src)]).unwrap();
        let w: Vec<&str> = t.split_whitespace().collect();
        assert_eq!(w, vec!["a", "c", "g"]);
    }

    #[test]
    fn include_and_builtin_headers() {
        let t = run(&[
            (
                "d/top.va",
                "`include \"disciplines.vams\"\n`include \"sub.va\"\nz=`B;",
            ),
            ("d/sub.va", "`define B 7\n"),
        ])
        .unwrap();
        assert!(t.contains("discipline electrical"));
        assert!(t.contains("z=7;"));
    }

    #[test]
    fn continuation_keeps_lines() {
        let mut sm = SourceMap::default();
        let src = "`define M(a) a + \\\n  1\nq = `M(2);\nr";
        let mut rd = |_: &str| Some(src.to_string());
        let o = preprocess("t.va", &mut rd, &mut sm, &Options::default()).unwrap();
        assert!(o.text.contains("q = 2 +    1;"), "{:?}", o.text);
        let r = o.text.rfind('r').unwrap();
        assert_eq!(o.loc_at(r).line, 4);
    }

    #[test]
    fn declines() {
        assert_eq!(
            run(&[("a.va", "x = `NOPE;")]).unwrap_err().key,
            "va:pp:NOPE"
        );
        assert_eq!(
            run(&[("a.va", "`ifdef A\nx")]).unwrap_err().key,
            "va:pp:unterminated_ifdef"
        );
        assert_eq!(
            run(&[("a.va", "`define R `R\nx=`R;")]).unwrap_err().key,
            "va:pp:macro_depth"
        );
        assert_eq!(
            run(&[("a.va", "`include \"a.va\"")]).unwrap_err().key,
            "va:pp:include_depth"
        );
    }
}
